#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! DS-8 (public datastore plan): the catalogue tools end to end, through the
//! real engine. A scripted model proposes the tools, a scripted search
//! service answers them, a shop held in this file answers the live check, and
//! the engine's own grounding check reads the reply against what the tools
//! returned. No network: the manual run against the real index and a real
//! model is the plan's second half and needs Q3.
use nscore::*;
use nsdatastore::{
    ApiKey, Catalogue, DatastoreError, IndexNames, IndexUid, MeiliClient, ProductId, Quantity,
    ScriptedTransport, Stock, StockCheck, StockLevel, UnixSeconds,
};
use nsengine::script::ScriptedEmitter;
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// When the index last read every test product's stock.
const CHECKED: u64 = 1_795_000_000;
/// Ten minutes after it.
const NOW: u64 = CHECKED + 600;

struct NullChannel;
#[async_trait::async_trait]
impl Channel for NullChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        Err(ChannelError::Closed)
    }
    async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

/// The shop the live check asks: a piece count per id, which a test can
/// change between turns, as a sale would. An id it does not hold is gone.
struct Shop {
    stock: Mutex<HashMap<String, Stock>>,
    asked: Mutex<Vec<Vec<String>>>,
}

impl Shop {
    fn new(stock: &[(&str, Stock)]) -> Arc<Self> {
        Arc::new(Self {
            stock: Mutex::new(stock.iter().map(|(id, s)| (id.to_string(), *s)).collect()),
            asked: Mutex::new(Vec::new()),
        })
    }

    fn sell(&self, id: &str) {
        self.stock
            .lock()
            .unwrap()
            .insert(id.to_string(), Stock::Gone);
    }
}

#[async_trait::async_trait]
impl StockCheck for Shop {
    async fn stock_for(&self, ids: &[ProductId]) -> Result<Vec<StockLevel>, DatastoreError> {
        self.asked
            .lock()
            .unwrap()
            .push(ids.iter().map(|i| i.as_str().to_string()).collect());
        let stock = self.stock.lock().unwrap();
        Ok(ids
            .iter()
            .map(|id| {
                let s = stock.get(id.as_str()).copied().unwrap_or(Stock::Gone);
                StockLevel::new(id.clone(), s)
            })
            .collect())
    }
}

fn pieces(n: u32) -> Stock {
    Stock::Available(Some(Quantity::new(n)))
}

/// A stored product as the index returns it. `price` is in whole crowns.
fn product(id: &str, name: &str, price: u64) -> Value {
    json!({
        "v": 1, "id": id, "reference": null,
        "name": name,
        "description": "Bezdrátový headset pro hovory.",
        "price_minor": price * 100, "price_original_minor": null, "currency": "CZK",
        "availability": "in_stock", "quantity": 1, "gone_at": null,
        "condition": "Rozbalené", "warranty_months": 24,
        "category": ["Audio", "Sluchátka"], "manufacturer": "Example",
        "features": {},
        "url": format!("https://shop.example/{id}.html"),
        "updated_at": CHECKED, "stock_checked_at": CHECKED
    })
}

/// The search service's answer holding these documents.
fn page(docs: Vec<Value>) -> Result<nsdatastore::Response, nsdatastore::TransportFailure> {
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

/// The company `acme`'s three tools over the scripted service and the shop.
fn tools(
    replies: Vec<Result<nsdatastore::Response, nsdatastore::TransportFailure>>,
    shop: Arc<Shop>,
) -> (Vec<Arc<dyn Tool>>, Arc<ScriptedTransport>) {
    let transport = Arc::new(ScriptedTransport::new(replies));
    let client = MeiliClient::new(transport.clone(), ApiKey::new("search-key").unwrap());
    let names = IndexNames::new(&IndexUid::parse("acme").unwrap()).unwrap();
    let live: Arc<dyn StockCheck> = shop;
    let catalogue = Catalogue::new(client, &names, Some(live))
        .with_clock(Box::new(|| UnixSeconds::new(NOW)))
        .with_live_limit(Duration::from_millis(500));
    (catalogue.into_tools(), transport)
}

fn call(action: &str, args: Value) -> Emission {
    Emission {
        proposal: Proposal {
            rationale: format!("look it up with {action}"),
            action: action.into(),
            args,
        },
        answer: None,
        say: None,
    }
}

/// An emission that ends the turn with this reply.
fn answers(text: &str) -> Emission {
    Emission {
        proposal: Proposal {
            rationale: format!("{} {text}", ANSWERED_IN_EMITTER_PREFIX),
            action: "respond_directly".into(),
            args: json!({}),
        },
        answer: Some(text.into()),
        say: None,
    }
}

fn engine(
    emissions: Vec<Emission>,
    tools: Vec<Arc<dyn Tool>>,
    store: Arc<InMemoryStore>,
) -> Engine {
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(ScriptedEmitter::answering(emissions)));
    b.set_memory(store);
    b.set_channel(Box::new(NullChannel));
    b.set_consolidator(Box::new(NoopConsolidator));
    for tool in tools {
        b.add_tool(tool);
    }
    Engine::with_clock(
        b.build().unwrap(),
        EngineConfig::default(),
        Box::new(|| Timestamp(42)),
    )
}

async fn turn(e: &Engine, sid: &SessionId, text: &str) -> String {
    e.run_turn(Incoming {
        session: sid.clone(),
        text: text.into(),
    })
    .await
    .unwrap()
}

/// What each tool call of the session returned, in order.
fn tool_summaries(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|ev| match &ev.kind {
            EventKind::ToolReturned {
                outcome: ToolOutcome::Ok { output },
                ..
            } => Some(output.summary.clone()),
            EventKind::ToolReturned {
                outcome: ToolOutcome::Err { kind, detail },
                ..
            } => Some(format!("ERR {kind}: {detail}")),
            _ => None,
        })
        .collect()
}

/// The spans the grounding check flagged, one list per flagged reply.
fn flagged(events: &[Event]) -> Vec<Vec<String>> {
    events
        .iter()
        .filter_map(|ev| match &ev.kind {
            EventKind::ReplyFlagged { spans, .. } => Some(spans.clone()),
            _ => None,
        })
        .collect()
}

/// Two headsets match; the shop says the cheaper one has just sold.
fn two_hits_one_sold() -> (Vec<Arc<dyn Tool>>, Arc<ScriptedTransport>, Arc<Shop>) {
    let shop = Shop::new(&[("101", pieces(1)), ("102", Stock::Gone)]);
    let (tools, transport) = tools(
        vec![page(vec![
            product("101", "Jabra Evolve2 65", 4404),
            product("102", "Plantronics Voyager 4220", 1299),
        ])],
        shop.clone(),
    );
    (tools, transport, shop)
}

#[tokio::test]
async fn the_live_check_drops_a_sold_hit_and_a_reply_quoting_the_other_is_grounded() {
    let (tools, transport, shop) = two_hits_one_sold();
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("ds8-grounded".into());
    let reply_text = "Máme Jabra Evolve2 65 za 4404 CZK, poslední kus.";
    let e = engine(
        vec![
            call("search_products", json!({"query": "sluchátka"})),
            answers(reply_text),
        ],
        tools,
        store.clone(),
    );

    let reply = turn(&e, &sid, "Máte nějaká bezdrátová sluchátka?").await;
    assert_eq!(reply, reply_text);

    // One search on the company's products index, then one live check of
    // both hits.
    let sent = transport.sent();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].path.contains("acme"), "{:?}", sent[0].path);
    assert_eq!(
        *shop.asked.lock().unwrap(),
        vec![vec!["101".to_string(), "102".to_string()]]
    );

    // The model was shown the item on offer and not the one that sold.
    let events = store.load(&sid).await.unwrap();
    let returned = tool_summaries(&events);
    assert_eq!(returned.len(), 1, "{returned:?}");
    assert!(
        returned[0].contains("id 101: Jabra Evolve2 65 | 4404 CZK"),
        "{}",
        returned[0]
    );
    assert!(!returned[0].contains("102"), "{}", returned[0]);
    assert!(!returned[0].contains("1299"), "{}", returned[0]);
    assert!(
        returned[0].contains("1 more matched but the shop says they have just sold"),
        "{}",
        returned[0]
    );

    // The price it quoted is in what the tool returned, so nothing is flagged.
    assert_eq!(flagged(&events), Vec::<Vec<String>>::new());
}

/// The control for the test above: the grounding check does read the tool's
/// output. A reply quoting the sold item's price states a number the model
/// was never shown, because the live check took that hit out.
#[tokio::test]
async fn a_reply_quoting_the_price_of_the_sold_hit_is_flagged() {
    let (tools, _, _) = two_hits_one_sold();
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("ds8-flagged".into());
    let reply_text = "Máme Jabra Evolve2 65 a ještě jedna sluchátka za 1299 CZK.";
    let e = engine(
        vec![
            call("search_products", json!({"query": "sluchátka"})),
            answers(reply_text),
        ],
        tools,
        store.clone(),
    );

    let reply = turn(&e, &sid, "Máte nějaká levná sluchátka?").await;
    // Flagged, logged, and still the reply (the engine observes, it does
    // not rewrite).
    assert_eq!(reply, reply_text);
    let events = store.load(&sid).await.unwrap();
    assert_eq!(flagged(&events), vec![vec!["1299".to_string()]]);
}

/// The sold-item case: the search shows an item on offer, the shop sells it
/// before the customer asks about it, and `get_product` says it is sold,
/// because it asks the shop again rather than trusting the earlier search.
#[tokio::test]
async fn an_item_sold_between_the_search_and_the_question_is_reported_sold() {
    let shop = Shop::new(&[("101", pieces(1))]);
    let (tools, transport) = tools(
        vec![
            page(vec![product("101", "Jabra Evolve2 65", 4404)]),
            page(vec![product("101", "Jabra Evolve2 65", 4404)]),
        ],
        shop.clone(),
    );
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("ds8-sold".into());
    let first = "Máme Jabra Evolve2 65 za 4404 CZK.";
    let second = "Bohužel, Jabra Evolve2 65 se právě prodala a už není k dispozici.";
    let e = engine(
        vec![
            call("search_products", json!({"query": "jabra"})),
            answers(first),
            call("get_product", json!({"id": "101"})),
            answers(second),
        ],
        tools,
        store.clone(),
    );

    assert_eq!(turn(&e, &sid, "Máte sluchátka Jabra?").await, first);
    // Someone else buys the last piece in the shop.
    shop.sell("101");
    assert_eq!(turn(&e, &sid, "Můžu si je objednat?").await, second);

    assert_eq!(transport.sent().len(), 2);
    assert_eq!(
        *shop.asked.lock().unwrap(),
        vec![vec!["101".to_string()], vec!["101".to_string()]]
    );
    let events = store.load(&sid).await.unwrap();
    let returned = tool_summaries(&events);
    assert_eq!(returned.len(), 2, "{returned:?}");
    assert!(returned[0].contains("1 piece left"), "{}", returned[0]);
    assert!(
        returned[1].contains("Status: SOLD, not available: the shop says so, checked just now."),
        "{}",
        returned[1]
    );
    assert_eq!(flagged(&events), Vec::<Vec<String>>::new());
}
