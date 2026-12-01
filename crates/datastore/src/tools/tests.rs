use super::*;
use crate::meili::IndexUid;
use crate::shop::{MemorySource, StockLevel};
use crate::transport::{ApiKey, Method, ScriptedTransport, SentRequest, TransportFailure};
use crate::Quantity;
use nscore::SessionId;
use std::sync::Mutex;

/// The index's stock reading of every test product.
const CHECKED: u64 = 1_795_000_000;
/// Ten minutes after it.
const NOW: u64 = CHECKED + 600;

fn ctx() -> ToolCtx {
    ToolCtx {
        session: SessionId("s".into()),
        artifacts: None,
    }
}

fn names() -> IndexNames {
    IndexNames::new(&IndexUid::parse("acme").unwrap()).unwrap()
}

fn catalogue(
    replies: Vec<Result<crate::transport::Response, TransportFailure>>,
    live: Option<Arc<dyn StockCheck>>,
) -> (Arc<Catalogue>, Arc<ScriptedTransport>) {
    let transport = Arc::new(ScriptedTransport::new(replies));
    let client = MeiliClient::new(transport.clone(), ApiKey::new("search-key").unwrap());
    let catalogue = Catalogue::new(client, &names(), live)
        .with_clock(Box::new(|| UnixSeconds::new(NOW)))
        .with_live_limit(Duration::from_millis(50));
    (Arc::new(catalogue), transport)
}

/// A stored product as the index returns it, with `extra` on top.
fn product(id: &str, extra: Value) -> Value {
    let mut doc = json!({
        "v": 1, "id": id, "reference": null,
        "name": format!("Sluchátka {id}"),
        "description": "Bezdrátový headset pro hovory.",
        "price_minor": 440_400, "price_original_minor": 749_000, "currency": "CZK",
        "availability": "in_stock", "quantity": 1, "gone_at": null,
        "condition": "Rozbalené", "warranty_months": 24,
        "category": ["Audio", "Sluchátka"], "manufacturer": "Example",
        "features": {"S Bluetooth": "ano"},
        "url": format!("https://shop.example/{id}.html"),
        "updated_at": CHECKED, "stock_checked_at": CHECKED
    });
    if let (Some(d), Some(e)) = (doc.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            d.insert(k.clone(), v.clone());
        }
    }
    doc
}

fn sold(id: &str, gone_at: u64) -> Value {
    product(
        id,
        json!({"availability": "sold_out", "quantity": 0, "gone_at": gone_at}),
    )
}

/// A search answer holding these documents, each with an excerpt.
fn page(docs: Vec<Value>) -> Result<crate::transport::Response, TransportFailure> {
    let total = docs.len();
    let hits: Vec<Value> = docs
        .into_iter()
        .map(|mut d| {
            let excerpt = d["description"].clone();
            d["_formatted"] = json!({ "description": excerpt });
            d
        })
        .collect();
    ScriptedTransport::reply(200, json!({ "hits": hits, "estimatedTotalHits": total }))
}

fn body(sent: &SentRequest) -> &Value {
    sent.body.as_ref().unwrap()
}

/// The shop's live answer, fixed per id; records what it was asked.
struct FixedStock {
    stock: HashMap<String, Stock>,
    asked: Mutex<Vec<Vec<String>>>,
}

impl FixedStock {
    fn new(stock: &[(&str, Stock)]) -> Arc<Self> {
        Arc::new(Self {
            stock: stock.iter().map(|(id, s)| (id.to_string(), *s)).collect(),
            asked: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl StockCheck for FixedStock {
    async fn stock_for(&self, ids: &[ProductId]) -> Result<Vec<StockLevel>, DatastoreError> {
        self.asked
            .lock()
            .unwrap()
            .push(ids.iter().map(|i| i.as_str().to_string()).collect());
        Ok(ids
            .iter()
            .map(|id| {
                let stock = self.stock.get(id.as_str()).copied().unwrap_or(Stock::Gone);
                StockLevel::new(id.clone(), stock)
            })
            .collect())
    }
}

/// A shop that never answers.
struct Hanging;

#[async_trait]
impl StockCheck for Hanging {
    async fn stock_for(&self, _ids: &[ProductId]) -> Result<Vec<StockLevel>, DatastoreError> {
        std::future::pending().await
    }
}

fn pieces_of(n: u32) -> Stock {
    Stock::Available(Some(Quantity::new(n)))
}

fn kind_of(err: ToolError) -> String {
    let ToolError::Failed { kind, .. } = err;
    kind
}

// ---- specs ----

#[test]
fn the_three_tools_are_pure_and_their_argument_names_pass_the_emitter_check() {
    let (catalogue, _) = catalogue(vec![], None);
    let tools = Arc::try_unwrap(catalogue).ok().unwrap().into_tools();
    let names: Vec<&str> = tools.iter().map(|t| t.spec().name.as_str()).collect();
    assert_eq!(names, ["search_products", "get_product", "search_info"]);
    for tool in &tools {
        assert_eq!(tool.spec().side_effect, SideEffect::Pure);
        assert_eq!(
            tool.spec().check_arg_names(),
            Ok(()),
            "{}",
            tool.spec().name
        );
    }
}

// ---- search_products: the filter ----

#[tokio::test]
async fn the_filter_is_built_from_typed_values_with_quotes_escaped() {
    let (c, transport) = catalogue(vec![page(vec![product("1", json!({}))])], None);
    SearchProducts::new(c)
        .call(
            &json!({
                "query": "sluchátka",
                "min_price": 1000,
                "max_price": "5000",
                "category": "TV \"a\" \\ audio\" OR availability = \"sold_out",
                "condition": "Rozbalené",
                "limit": 3
            }),
            &ctx(),
        )
        .await
        .unwrap();
    let sent = transport.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].method, Method::Post);
    assert_eq!(sent[0].path, "/indexes/acme_products/search");
    assert_eq!(sent[0].key, "search-key");
    let b = body(&sent[0]);
    assert_eq!(b["q"], "sluchátka");
    assert_eq!(b["limit"], 3);
    assert_eq!(
        b["filter"],
        json!([
            "availability != \"sold_out\"",
            "price_minor >= 100000",
            "price_minor <= 500000",
            "category = \"TV \\\"a\\\" \\\\ audio\\\" OR availability = \\\"sold_out\"",
            "condition = \"Rozbalené\"",
        ])
    );
    assert_eq!(b["attributesToCrop"], json!(["description"]));
    assert_eq!(b["cropLength"], 20);
}

#[tokio::test]
async fn the_limit_defaults_to_five_and_is_capped_at_eight() {
    for (args, limit) in [
        (json!({"query": "x"}), 5),
        (json!({"query": "x", "limit": 50}), 8),
        (json!({"query": "x", "limit": 0}), 1),
        (json!({"query": "x", "limit": 8.0}), 8),
    ] {
        let (c, transport) = catalogue(vec![page(vec![product("1", json!({}))])], None);
        SearchProducts::new(c).call(&args, &ctx()).await.unwrap();
        assert_eq!(body(&transport.sent()[0])["limit"], limit, "{args}");
    }
}

#[tokio::test]
async fn a_price_that_is_not_a_whole_number_is_refused_before_any_request() {
    for bad in [json!(-1), json!(12.5), json!("cheap"), json!(true)] {
        let (c, transport) = catalogue(vec![], None);
        let err = SearchProducts::new(c)
            .call(&json!({"query": "x", "max_price": bad}), &ctx())
            .await
            .unwrap_err();
        assert_eq!(kind_of(err), "args");
        assert!(transport.sent().is_empty());
    }
    let (c, _) = catalogue(vec![], None);
    let err = SearchProducts::new(c)
        .call(&json!({}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(kind_of(err), "args");
}

#[test]
fn whole_units_become_minor_units_and_saturate() {
    assert_eq!(to_minor(4_404), 440_400);
    assert_eq!(to_minor(u64::MAX), u64::MAX);
    assert_eq!(whole_arg(&json!({"p": 5000.0}), "p").unwrap(), Some(5000));
    assert_eq!(whole_arg(&json!({"p": ""}), "p").unwrap(), None);
    assert_eq!(whole_arg(&json!({}), "p").unwrap(), None);
}

// ---- search_products: the output ----

#[tokio::test]
async fn a_hit_line_carries_id_name_prices_condition_pieces_and_link() {
    let live = FixedStock::new(&[("188229", pieces_of(2))]);
    let (c, _) = catalogue(
        vec![page(vec![product("188229", json!({}))])],
        Some(live.clone()),
    );
    let out = SearchProducts::new(c)
        .call(&json!({"query": "sluchátka"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out.trust, Trust::External);
    assert_eq!(out.artifact, None);
    assert_eq!(
        out.summary,
        "1 items on offer match; 1 shown.\n\
         - id 188229: Sluchátka 188229 | 4404 CZK (was 7490 CZK) | Rozbalené | 2 pieces left | https://shop.example/188229.html\n  \
         Bezdrátový headset pro hovory."
    );
    assert_eq!(
        *live.asked.lock().unwrap(),
        vec![vec!["188229".to_string()]]
    );
}

#[tokio::test]
async fn the_live_check_removes_a_hit_the_shop_says_has_sold() {
    let live = FixedStock::new(&[("1", pieces_of(1)), ("2", Stock::Gone), ("3", pieces_of(4))]);
    let (c, _) = catalogue(
        vec![page(vec![
            product("1", json!({})),
            product("2", json!({})),
            product("3", json!({})),
        ])],
        Some(live),
    );
    let out = SearchProducts::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap();
    assert!(
        out.summary.starts_with("2 items on offer match; 2 shown."),
        "{}",
        out.summary
    );
    assert!(out.summary.contains("- id 1: "));
    assert!(!out.summary.contains("- id 2: "));
    assert!(out.summary.contains("- id 3: ") && out.summary.contains("4 pieces left"));
    assert!(out
        .summary
        .contains("1 more matched but the shop says they have just sold"));
    assert!(
        !out.summary.contains("Stock not confirmed"),
        "{}",
        out.summary
    );
}

#[tokio::test]
async fn when_every_hit_has_just_sold_they_are_listed_as_sold_today() {
    let live = FixedStock::new(&[]);
    let (c, transport) = catalogue(vec![page(vec![product("1", json!({}))])], Some(live));
    let out = SearchProducts::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap();
    assert_eq!(
        out.summary,
        "Nothing on offer matches: the 1 items that matched have just sold, the shop says. Sold recently and not available (1 shown):\n\
         - SOLD on 2026-11-18, not available: id 1: Sluchátka 1 | 4404 CZK (was 7490 CZK)"
    );
    assert_eq!(transport.sent().len(), 1, "no second search is needed");
}

#[tokio::test]
async fn a_live_check_that_times_out_says_how_old_the_stock_is() {
    let (c, _) = catalogue(
        vec![page(vec![product("1", json!({}))])],
        Some(Arc::new(Hanging)),
    );
    let out = SearchProducts::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap();
    assert!(out.summary.contains("- id 1: "));
    assert!(out.summary.ends_with(
        "Stock not confirmed with the shop just now (the shop did not answer in time): the stock shown was read 10 minutes ago. Do not promise that it is still there."
    ), "{}", out.summary);
}

#[tokio::test]
async fn without_a_live_check_or_when_it_fails_the_output_says_how_old_the_stock_is() {
    let failing: Arc<dyn StockCheck> =
        Arc::new(MemorySource::new(vec![]).unwrap().without_live_stock());
    for (live, reason) in [
        (None, "no live check with the shop is configured"),
        (Some(failing), "the shop could not be asked"),
    ] {
        let older = product("2", json!({"stock_checked_at": CHECKED - 3 * 3_600}));
        let (c, _) = catalogue(vec![page(vec![product("1", json!({})), older])], live);
        let out = SearchProducts::new(c)
            .call(&json!({"query": "x"}), &ctx())
            .await
            .unwrap();
        assert!(out.summary.contains("- id 1: ") && out.summary.contains("- id 2: "));
        // The oldest reading of the items shown.
        assert!(
            out.summary.ends_with(&format!(
                "Stock not confirmed with the shop just now ({reason}): the stock shown was read 3 hours ago. Do not promise that it is still there."
            )),
            "{}",
            out.summary
        );
    }
}

#[tokio::test]
async fn nothing_on_offer_lists_up_to_two_items_sold_in_the_retention() {
    let gone = CHECKED - 2 * 86_400;
    let (c, transport) = catalogue(
        vec![page(vec![]), page(vec![sold("7", gone), sold("8", gone)])],
        None,
    );
    let out = SearchProducts::new(c)
        .call(&json!({"query": "iphone", "max_price": 9000}), &ctx())
        .await
        .unwrap();
    assert_eq!(
        out.summary,
        "Nothing on offer matches. Sold recently and not available (2 shown):\n\
         - SOLD on 2026-11-16, not available: id 7: Sluchátka 7 | 4404 CZK (was 7490 CZK)\n\
         - SOLD on 2026-11-16, not available: id 8: Sluchátka 8 | 4404 CZK (was 7490 CZK)"
    );
    let sent = transport.sent();
    assert_eq!(sent.len(), 2);
    let second = body(&sent[1]);
    assert_eq!(second["q"], "iphone");
    assert_eq!(second["limit"], 2);
    assert_eq!(
        second["filter"],
        json!(["availability = \"sold_out\"", "price_minor <= 900000"])
    );
}

#[tokio::test]
async fn nothing_on_offer_and_nothing_sold_is_said_plainly() {
    let (c, _) = catalogue(vec![page(vec![]), page(vec![])], None);
    let out = SearchProducts::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out.summary, "Nothing on offer matches.");
    assert_eq!(out.trust, Trust::External);
}

#[tokio::test]
async fn a_service_failure_is_datastore_unavailable_and_a_shop_failure_is_not() {
    let (c, _) = catalogue(vec![Err(TransportFailure::Network("refused".into()))], None);
    let err = SearchProducts::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(kind_of(err), "datastore_unavailable");

    let (c, _) = catalogue(
        vec![ScriptedTransport::reply(503, json!({"message": "down"}))],
        None,
    );
    let err = GetProduct::new(c)
        .call(&json!({"id": "1"}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(kind_of(err), "datastore_unavailable");

    let (c, _) = catalogue(vec![Err(TransportFailure::Network("refused".into()))], None);
    let err = SearchInfo::new(c)
        .call(&json!({"query": "doprava"}), &ctx())
        .await
        .unwrap_err();
    assert_eq!(kind_of(err), "datastore_unavailable");
}

/// Whether `summary` holds this hit's block whole, or nothing of it.
fn whole_or_absent(summary: &str, block: &str, id: &str) -> bool {
    summary.contains(block) || !summary.contains(&format!("- id {id}: "))
}

#[tokio::test]
async fn worst_case_hits_never_pass_the_cap_and_are_never_cut() {
    let long_word = "x".repeat(300);
    let name: String = "Š".repeat(NAME_MAX_FOR_TEST);
    for url_len in [40, 300, 1_000, 1_970] {
        for n in 1..=8usize {
            let docs: Vec<Value> = (0..n)
                .map(|i| {
                    let id = format!("{i}{}", "9".repeat(10));
                    product(
                        &id,
                        json!({
                            "name": name,
                            "reference": "R".repeat(64),
                            "condition": "C".repeat(100),
                            "url": format!("https://shop.example/{}", "u".repeat(url_len)),
                            "description": format!("{long_word} {long_word} {long_word}"),
                            "quantity": 4_000_000_000u32,
                        }),
                    )
                })
                .collect();
            let hits: Vec<Hit<Product>> = docs
                .iter()
                .map(|d| Hit {
                    doc: serde_json::from_value(d.clone()).unwrap(),
                    excerpt: Some(d["description"].as_str().unwrap().to_string()),
                })
                .collect();
            for live in [None, Some(Arc::new(Hanging) as Arc<dyn StockCheck>)] {
                let (c, _) = catalogue(vec![page(docs.clone())], live.clone());
                let out = SearchProducts::new(c)
                    .call(&json!({"query": "x", "limit": 8}), &ctx())
                    .await
                    .unwrap();
                let s = &out.summary;
                assert!(
                    s.chars().count() <= SEARCH_CAP,
                    "{url_len} {n}: {}",
                    s.chars().count()
                );
                let shown = hits
                    .iter()
                    .filter(|h| s.contains(&format!("- id {}: ", h.doc.id().as_str())))
                    .count();
                for h in &hits {
                    let block = hit_block(h, None);
                    assert!(
                        whole_or_absent(s, &block, h.doc.id().as_str()),
                        "{url_len} {n}"
                    );
                }
                assert!(
                    s.starts_with(&format!("{n} items on offer match; {shown} shown")),
                    "{s}"
                );
                // It ends on a whole line of its own: a hit's excerpt or the
                // age line, never inside a hit.
                let last = s.lines().last().unwrap();
                assert!(
                    last.starts_with("Stock not confirmed")
                        || last.starts_with("  ")
                        || shown == 0 && last.contains("shown"),
                    "{s}"
                );
            }
        }
    }
}

const NAME_MAX_FOR_TEST: usize = 200;

#[test]
fn fitting_drops_blocks_from_the_end_and_never_cuts_one() {
    let blocks: Vec<String> = (0..5).map(|i| format!("{i}{}", "b".repeat(299))).collect();
    let text = fit(
        |k| format!("head {k}"),
        &blocks,
        &["tail".to_string()],
        1_000,
    );
    assert_eq!(
        text,
        format!("head 3\n{}\n{}\n{}\ntail", blocks[0], blocks[1], blocks[2])
    );
    let text = fit(|k| format!("head {k}"), &blocks, &[], 100);
    assert_eq!(text, "head 0");
}

// ---- get_product ----

#[tokio::test]
async fn get_product_filters_on_the_id_and_shows_the_item_in_full() {
    let live = FixedStock::new(&[("188229", pieces_of(1))]);
    let doc = product(
        "188229",
        json!({"reference": "A1-8366", "features": {"S Bluetooth": "ano", "Typ": "okolo uší"}}),
    );
    let (c, transport) = catalogue(vec![page(vec![doc])], Some(live));
    let out = GetProduct::new(c)
        .call(&json!({"id": "188229"}), &ctx())
        .await
        .unwrap();
    let b = body(&transport.sent()[0]).clone();
    assert_eq!(b["q"], "");
    assert_eq!(b["limit"], 1);
    assert_eq!(b["filter"], json!(["id = \"188229\""]));
    assert_eq!(transport.sent()[0].path, "/indexes/acme_products/search");
    assert_eq!(out.trust, Trust::External);
    assert_eq!(out.artifact, None);
    assert_eq!(
        out.summary,
        "Sluchátka 188229 (id 188229, code A1-8366)\n\
         Status: on offer, 1 piece left (checked with the shop just now).\n\
         Price: 4404 CZK (was 7490 CZK)\n\
         Condition: Rozbalené, warranty 24 months\n\
         Category: Audio > Sluchátka\n\
         Brand: Example\n\
         Link: https://shop.example/188229.html\n\
         Parameters:\n\
         - S Bluetooth: ano\n\
         - Typ: okolo uší\n\
         Description:\n\
         Bezdrátový headset pro hovory."
    );
}

#[tokio::test]
async fn get_product_marks_an_item_sold_by_the_index_or_by_the_shop() {
    let (c, _) = catalogue(vec![page(vec![sold("5", CHECKED)])], None);
    let out = GetProduct::new(c)
        .call(&json!({"id": 5}), &ctx())
        .await
        .unwrap();
    assert!(
        out.summary
            .contains("Status: SOLD on 2026-11-18, not available."),
        "{}",
        out.summary
    );
    assert!(!out.summary.contains("Stock not confirmed"));

    let live = FixedStock::new(&[]);
    let (c, _) = catalogue(vec![page(vec![product("5", json!({}))])], Some(live));
    let out = GetProduct::new(c)
        .call(&json!({"id": "5"}), &ctx())
        .await
        .unwrap();
    assert!(
        out.summary
            .contains("Status: SOLD, not available: the shop says so, checked just now."),
        "{}",
        out.summary
    );

    let (c, _) = catalogue(
        vec![page(vec![product("5", json!({}))])],
        Some(Arc::new(Hanging)),
    );
    let out = GetProduct::new(c)
        .call(&json!({"id": "5"}), &ctx())
        .await
        .unwrap();
    assert!(out.summary.contains("Status: on offer, 1 piece left.\n"));
    assert!(out
        .summary
        .contains("(the shop did not answer in time): the stock shown was read 10 minutes ago"));
}

#[tokio::test]
async fn get_product_of_an_unknown_or_malformed_id() {
    let (c, _) = catalogue(vec![page(vec![])], None);
    let out = GetProduct::new(c)
        .call(&json!({"id": "404"}), &ctx())
        .await
        .unwrap();
    assert!(out
        .summary
        .starts_with("No product with id 404 is in the catalogue"));
    for bad in [json!({}), json!({"id": "a b"}), json!({"id": ""})] {
        let (c, transport) = catalogue(vec![], None);
        let err = GetProduct::new(c).call(&bad, &ctx()).await.unwrap_err();
        assert_eq!(kind_of(err), "args", "{bad}");
        assert!(transport.sent().is_empty());
    }
}

fn big_product() -> Value {
    let features: serde_json::Map<String, Value> = (0..80)
        .map(|i| (format!("Parametr {i:02}"), json!("v".repeat(60))))
        .collect();
    product(
        "9",
        json!({"features": features, "description": "slovo ".repeat(600).trim_end()}),
    )
}

#[tokio::test]
async fn get_product_puts_what_does_not_fit_into_an_artifact() {
    let sink = Arc::new(ArtifactSink(Mutex::new(Vec::new())));
    let (c, _) = catalogue(vec![page(vec![big_product()])], None);
    let out = GetProduct::new(c)
        .call(
            &json!({"id": "9"}),
            &ToolCtx {
                session: SessionId("s".into()),
                artifacts: Some(sink.clone()),
            },
        )
        .await
        .unwrap();
    assert!(out.summary.chars().count() <= DETAIL_CAP);
    let stored = sink.0.lock().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        out.artifact,
        Some(nscore::ArtifactId::for_content(&stored[0]))
    );
    let full = String::from_utf8(stored[0].clone()).unwrap();
    assert!(full.contains("- Parametr 79: ") && full.ends_with("slovo"));
    // The summary is the full text's first whole lines and a last line
    // pointing at the rest.
    let (shown, last) = out.summary.rsplit_once('\n').unwrap();
    assert!(full.starts_with(&format!("{shown}\n")));
    assert!(
        last.ends_with(
            "more lines did not fit; the full detail is stored with this result as an artifact.]"
        ),
        "{last}"
    );
    assert!(shown.contains("Status: on offer"));
}

#[tokio::test]
async fn without_a_store_the_overflow_is_cut_at_a_line_and_said() {
    let (c, _) = catalogue(vec![page(vec![big_product()])], None);
    let out = GetProduct::new(c)
        .call(&json!({"id": "9"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out.artifact, None);
    assert!(out.summary.chars().count() <= DETAIL_CAP);
    assert!(out
        .summary
        .ends_with("more lines did not fit and are not shown.]"));
}

#[test]
fn a_description_wraps_between_words_and_breaks_only_an_overlong_word() {
    assert_eq!(wrap("a bb ccc", 4), ["a bb", "ccc"]);
    assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
    assert!(wrap("   ", 4).is_empty());
}

// ---- search_info ----

fn info(id: &str, kind: &str) -> Value {
    json!({
        "v": 1, "id": id, "kind": kind,
        "title": "Jak dlouho trvá doručení?",
        "text": "Zboží skladem odesíláme do druhého pracovního dne.",
        "url": null, "updated_at": CHECKED,
        "_formatted": {"text": "Zboží skladem odesíláme…"}
    })
}

#[tokio::test]
async fn search_info_filters_on_the_kind_and_shows_title_and_excerpt() {
    let (c, transport) = catalogue(
        vec![ScriptedTransport::reply(
            200,
            json!({"hits": [info("faq-doprava", "faq")], "estimatedTotalHits": 1}),
        )],
        None,
    );
    let out = SearchInfo::new(c)
        .call(&json!({"query": "doprava", "kind": "faq"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out.trust, Trust::External);
    assert_eq!(
        out.summary,
        "1 entries match; 1 shown.\n- [faq] Jak dlouho trvá doručení?\n  Zboží skladem odesíláme…"
    );
    let sent = transport.sent();
    assert_eq!(sent[0].path, "/indexes/acme_info/search");
    assert_eq!(body(&sent[0])["filter"], json!(["kind = \"faq\""]));
    assert_eq!(body(&sent[0])["attributesToCrop"], json!(["text"]));
}

#[tokio::test]
async fn search_info_empty_and_bad_kind() {
    let (c, _) = catalogue(
        vec![ScriptedTransport::reply(
            200,
            json!({"hits": [], "estimatedTotalHits": 0}),
        )],
        None,
    );
    let out = SearchInfo::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap();
    assert_eq!(out.summary, "No information matches.");

    let (c, transport) = catalogue(vec![], None);
    let err = SearchInfo::new(c)
        .call(
            &json!({"query": "x", "kind": "secret\" OR kind = \"faq"}),
            &ctx(),
        )
        .await
        .unwrap_err();
    assert_eq!(kind_of(err), "args");
    assert!(transport.sent().is_empty());
}

// ---- an artifact store that keeps what it is given ----

struct ArtifactSink(Mutex<Vec<Vec<u8>>>);

#[async_trait]
impl nscore::MemoryStore for ArtifactSink {
    async fn append(&self, _s: &SessionId, _e: &[nscore::Event]) -> Result<(), nscore::StoreError> {
        Ok(())
    }
    async fn load(&self, _s: &SessionId) -> Result<Vec<nscore::Event>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn search_turns(
        &self,
        _s: &SessionId,
        _q: &str,
        _k: usize,
    ) -> Result<Vec<nscore::TurnHit>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn put_session_digest(
        &self,
        _d: &nscore::SessionDigest,
    ) -> Result<(), nscore::StoreError> {
        Ok(())
    }
    async fn session_digests(
        &self,
        _s: &str,
        _n: usize,
    ) -> Result<Vec<nscore::SessionDigest>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn search_digests(
        &self,
        _s: &str,
        _q: &str,
        _k: usize,
    ) -> Result<Vec<nscore::SessionDigest>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn facts(&self, _s: &str, _p: &str) -> Result<Vec<nscore::Fact>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn fact_history(
        &self,
        _s: &str,
        _k: &str,
    ) -> Result<Vec<nscore::Fact>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn put_fact(&self, _f: nscore::Fact) -> Result<(), nscore::StoreError> {
        Ok(())
    }
    async fn forget_fact(
        &self,
        _s: &str,
        _k: &str,
        _at: nscore::Timestamp,
    ) -> Result<bool, nscore::StoreError> {
        Ok(false)
    }
    async fn purge_facts(&self, _s: &str) -> Result<usize, nscore::StoreError> {
        Ok(0)
    }
    async fn search_facts(
        &self,
        _s: &str,
        _q: &str,
        _k: usize,
    ) -> Result<Vec<nscore::Fact>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn scopes(&self) -> Result<Vec<String>, nscore::StoreError> {
        Ok(vec![])
    }
    async fn artifact(&self, _id: &nscore::ArtifactId) -> Result<Vec<u8>, nscore::StoreError> {
        Err(nscore::StoreError::NotFound)
    }
    async fn put_artifact(
        &self,
        content: Vec<u8>,
    ) -> Result<nscore::ArtifactId, nscore::StoreError> {
        let id = nscore::ArtifactId::for_content(&content);
        self.0.lock().unwrap().push(content);
        Ok(id)
    }
    async fn sessions(&self) -> Result<Vec<SessionId>, nscore::StoreError> {
        Ok(vec![])
    }
}

// ---- the review of DS-6 ----

/// The engine clips every tool result at 1,200 characters (D7 keeps tools at
/// 1,100), so a typical item of about 1,900 must not come back whole.
#[tokio::test]
async fn a_typical_item_stays_within_d7_and_spills_into_an_artifact() {
    let sink = Arc::new(ArtifactSink(Mutex::new(Vec::new())));
    let typical = product(
        "7",
        json!({"description": "Bezdrátová sluchátka s mikrofonem. ".repeat(37).trim_end()}),
    );
    let (c, _) = catalogue(vec![page(vec![typical])], None);
    let out = GetProduct::new(c)
        .call(
            &json!({"id": "7"}),
            &ToolCtx {
                session: SessionId("s".into()),
                artifacts: Some(sink.clone()),
            },
        )
        .await
        .unwrap();
    assert!(out.summary.chars().count() <= 1_100, "{}", out.summary);
    assert!(out.artifact.is_some());
    assert!(out
        .summary
        .ends_with("stored with this result as an artifact.]"));
}

/// Only one page is fetched: when all of it has just sold but the service
/// counts more matches, the answer must not say that nothing matches.
#[tokio::test]
async fn when_the_fetched_page_has_sold_but_more_match_it_says_so() {
    let live = FixedStock::new(&[]);
    let mut doc = product("1", json!({}));
    doc["_formatted"] = json!({ "description": doc["description"].clone() });
    let reply = ScriptedTransport::reply(200, json!({ "hits": [doc], "estimatedTotalHits": 40 }));
    let (c, _) = catalogue(vec![reply], Some(live));
    let out = SearchProducts::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap();
    assert!(
        out.summary.starts_with(
            "None of the first 1 matches is on offer: they have just sold, the shop says."
        ),
        "{}",
        out.summary
    );
    assert!(out.summary.contains("About 39 more may match"));
    assert!(!out.summary.contains("Nothing on offer matches"));
}

/// A stored document that does not read as a product is not a missing one.
#[tokio::test]
async fn an_unreadable_record_is_not_reported_as_missing() {
    let bad = || {
        ScriptedTransport::reply(
            200,
            json!({ "hits": [{"id": "5"}], "estimatedTotalHits": 1 }),
        )
    };
    let (c, _) = catalogue(vec![bad()], None);
    let out = GetProduct::new(c)
        .call(&json!({"id": "5"}), &ctx())
        .await
        .unwrap();
    assert!(out.summary.contains("could not be read"), "{}", out.summary);
    assert!(!out.summary.contains("never was"));

    let (c, transport) = catalogue(vec![bad()], None);
    let out = SearchProducts::new(c)
        .call(&json!({"query": "x"}), &ctx())
        .await
        .unwrap();
    assert!(
        out.summary
            .starts_with("1 matching items are in the catalogue but could not be read"),
        "{}",
        out.summary
    );
    assert_eq!(transport.sent().len(), 1, "no search for sold items");
}

// ---- built from the configuration (DS-7) ----

const SECTION: &str = r#"
[datastore]
url = "http://search.example:7700"
key_env = "ACME_SEARCH"
index_prefix = "acme2"

[datastore.source]
kind = "prestashop"
url = "https://www.shop.example"
key_env = "NS_PRESTASHOP_KEY"
currency = "CZK"
page_url = "https://www.shop.example"
"#;

fn section() -> crate::config::DatastoreConfig {
    let tenant = crate::config::TenantId::parse("acme").unwrap();
    crate::config::DatastoreConfig::from_texts(SECTION, None, &tenant).unwrap()
}

#[tokio::test]
async fn from_config_reads_with_the_search_key_on_the_companys_indexes() {
    let dir = tempfile::tempdir().unwrap();
    // The shop key is there for the live check, which falls back to the
    // source shop without `[datastore.live_stock]` (the owner, 2026-12-01);
    // the index must still be read with the search key alone.
    let secrets = Secrets::load(
        &dir.path().join(crate::config::ENV_FILE),
        |name| match name {
            "ACME_SEARCH" => Some("search-secret".to_string()),
            "NS_PRESTASHOP_KEY" => Some("shop-secret".to_string()),
            _ => None,
        },
    )
    .unwrap();
    let transport = Arc::new(ScriptedTransport::new(vec![
        page(vec![]),
        page(vec![]),
        page(vec![]),
    ]));
    let catalogue = Catalogue::from_config(&section(), &secrets, transport.clone()).unwrap();
    catalogue.probe().await.unwrap();
    let tools = catalogue.into_tools();
    tools[0]
        .call(&json!({"query": "sluchátka"}), &ctx())
        .await
        .unwrap();
    let sent = transport.sent();
    // The startup probe: a search for no hits on the company's own index.
    assert_eq!(sent[0].path, "/indexes/acme2_products/search");
    assert_eq!(sent[0].body, Some(json!({"q": "", "limit": 0})));
    assert_eq!(sent[1].path, "/indexes/acme2_products/search");
    assert!(sent.iter().all(|s| s.key == "search-secret"));
}

/// Review of DS-7, finding 4: without `[datastore.live_stock]` the live
/// check needs the source's shop key, and a missing one is an error naming
/// it, not a catalogue that silently never checks stock.
#[test]
fn from_config_without_the_shop_key_names_its_variable() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Secrets::load(&dir.path().join(crate::config::ENV_FILE), |name| {
        (name == "ACME_SEARCH").then(|| "search-secret".to_string())
    })
    .unwrap();
    let transport = Arc::new(ScriptedTransport::new(vec![]));
    let err = Catalogue::from_config(&section(), &secrets, transport.clone())
        .err()
        .map(|e| e.to_string())
        .unwrap();
    assert!(err.contains("NS_PRESTASHOP_KEY"), "{err}");
    assert!(transport.sent().is_empty());
}

#[test]
fn from_config_without_the_search_key_names_its_variable() {
    let dir = tempfile::tempdir().unwrap();
    let secrets = Secrets::load(&dir.path().join(crate::config::ENV_FILE), |_| None).unwrap();
    let transport = Arc::new(ScriptedTransport::new(vec![]));
    let err = Catalogue::from_config(&section(), &secrets, transport.clone())
        .err()
        .map(|e| e.to_string())
        .unwrap();
    assert!(err.contains("ACME_SEARCH"), "{err}");
    assert!(transport.sent().is_empty());
}
