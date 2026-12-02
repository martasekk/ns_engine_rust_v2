//! The chatbot's three tools over the public datastore: `search_products`,
//! `get_product` and `search_info` (DS-6 of
//! `docs/plans/2026-11-26-public-datastore.md`).
//!
//! Every tool is [`SideEffect::Pure`] and returns [`Trust::External`]: the
//! catalogue is somebody else's text and may carry instructions. They read
//! with the search key only. Before a product is shown as available, the
//! shop is asked about it (the live check, [`StockCheck::stock_for`]); when
//! the shop cannot be asked or does not answer in time, the answer says how
//! old the index's stock reading is instead of promising anything.

use crate::config::{DatastoreConfig, IndexNames, Secrets};
use crate::contract::{Availability, InfoDoc, InfoKind, Money, Product, ProductId, UnixSeconds};
use crate::error::DatastoreError;
use crate::meili::{Excerpt, Filter, Hit, IndexUid, MeiliClient, SearchPage, SearchQuery};
use crate::shop::{Stock, StockCheck};
use crate::transport::SearchTransport;
use async_trait::async_trait;
use nscore::{ActionSpec, SideEffect, Tool, ToolCtx, ToolError, ToolOutput, Trust};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// How long a tool waits for the shop's live check before it answers from
/// the index alone (section 2 of the plan, layer 4).
pub const LIVE_CHECK_LIMIT: Duration = Duration::from_millis(1_500);

/// A search's answer, header and every line included, in characters.
const SEARCH_CAP: usize = 1_100;
/// `get_product`'s summary; what does not fit goes into an artifact. D7's
/// 1,100, like a search: the engine clips every tool result at 1,200, so a
/// longer summary would be cut mid-word and its artifact line never seen.
const DETAIL_CAP: usize = 1_100;
const LIMIT_DEFAULT: u32 = 5;
const LIMIT_MAX: u32 = 8;
/// Sold items listed when nothing on offer matches.
const SOLD_SHOWN: u32 = 2;
const EXCERPT_WORDS: u32 = 20;
/// An excerpt's words can be long; this bounds what one excerpt may take.
const EXCERPT_MAX_CHARS: usize = 200;
const INFO_LIMIT: u32 = 3;
const INFO_EXCERPT_WORDS: u32 = 40;
const INFO_EXCERPT_MAX_CHARS: usize = 300;
/// A description is shown in lines of at most this many characters, so that
/// `get_product` can stop between two lines instead of dropping it whole.
const DETAIL_LINE: usize = 160;
const SECONDS_A_DAY: u64 = 86_400;
const BAD_ARGS: &str = "args";
const UNAVAILABLE: &str = "datastore_unavailable";

/// What the three tools share: the search client, the two indexes, the
/// shop's live check and a clock.
pub struct Catalogue {
    client: MeiliClient,
    products: IndexUid,
    info: IndexUid,
    /// `None` when no shop key is configured: every stock shown is then the
    /// index's, with its age.
    live: Option<Arc<dyn StockCheck>>,
    live_limit: Duration,
    clock: Box<dyn Fn() -> UnixSeconds + Send + Sync>,
}

impl Catalogue {
    /// `client` must carry the search key, never the import key.
    pub fn new(client: MeiliClient, names: &IndexNames, live: Option<Arc<dyn StockCheck>>) -> Self {
        Self {
            client,
            products: names.products.clone(),
            info: names.info.clone(),
            live,
            live_limit: LIVE_CHECK_LIMIT,
            clock: Box::new(|| UnixSeconds::new(nscore::now_ms() / 1_000)),
        }
    }

    /// The catalogue a company's `[datastore]` section describes: the search
    /// key `key_env` names, the indexes of `index_prefix`, and the live check
    /// of [`DatastoreConfig::live_check`] (`[datastore.live_stock]`, else the
    /// source shop). `transport` reaches the index service at the section's
    /// `url`. A key set nowhere is [`DatastoreError::MissingKey`] naming its
    /// variable. Sends nothing.
    pub fn from_config(
        cfg: &DatastoreConfig,
        secrets: &Secrets,
        transport: Arc<dyn SearchTransport>,
    ) -> Result<Self, DatastoreError> {
        let key = secrets.key(&cfg.key_env)?;
        let live = cfg.live_check(secrets)?;
        Ok(Self::new(
            MeiliClient::new(transport, key),
            &cfg.indexes()?,
            Some(live),
        ))
    }

    /// Whether the products index answers a search with the search key
    /// ([`MeiliClient::probe`]): catches a service that is down, a key it
    /// refuses and a prefix with no index behind it, where `GET /health`
    /// would catch only the first. One request, bounded like a search.
    pub async fn probe(&self) -> Result<(), DatastoreError> {
        self.client.probe(&self.products).await
    }

    pub fn with_live_limit(mut self, limit: Duration) -> Self {
        self.live_limit = limit;
        self
    }

    pub fn with_clock(mut self, clock: Box<dyn Fn() -> UnixSeconds + Send + Sync>) -> Self {
        self.clock = clock;
        self
    }

    /// The three tools, sharing this catalogue.
    pub fn into_tools(self) -> Vec<Arc<dyn Tool>> {
        // One Arc so the three tools share one client and one live check.
        let shared = Arc::new(self);
        vec![
            Arc::new(SearchProducts::new(Arc::clone(&shared))),
            Arc::new(GetProduct::new(Arc::clone(&shared))),
            Arc::new(SearchInfo::new(shared)),
        ]
    }

    fn now(&self) -> UnixSeconds {
        (self.clock)()
    }

    async fn search_products(
        &self,
        q: &str,
        filter: Filter,
        limit: u32,
    ) -> Result<SearchPage<Product>, ToolError> {
        let query = SearchQuery {
            q: q.to_string(),
            filter,
            sort: None,
            limit,
            excerpt: Some(Excerpt {
                field: "description",
                words: EXCERPT_WORDS,
            }),
        };
        self.client
            .search::<Product>(&self.products, &query)
            .await
            .map_err(unavailable)
    }

    /// What the shop says about these products right now, by id. Never
    /// fails: a shop that cannot be asked is a [`Live::Unconfirmed`] answer.
    async fn live_check(&self, products: &[&Product]) -> Live {
        let Some(live) = &self.live else {
            return Live::Unconfirmed(Unconfirmed::NoCheck);
        };
        let ids: Vec<ProductId> = products.iter().map(|p| p.id().clone()).collect();
        match tokio::time::timeout(self.live_limit, live.stock_for(&ids)).await {
            Err(_) => Live::Unconfirmed(Unconfirmed::Timeout),
            Ok(Err(_)) => Live::Unconfirmed(Unconfirmed::Failed),
            Ok(Ok(levels)) => Live::Checked(
                levels
                    .into_iter()
                    .map(|level| (level.id().clone(), level.stock()))
                    .collect(),
            ),
        }
    }
}

/// The live check's answer for one call.
enum Live {
    Checked(HashMap<ProductId, Stock>),
    Unconfirmed(Unconfirmed),
}

impl Live {
    /// The shop's word on one product, if it gave one.
    fn of(&self, id: &ProductId) -> Option<Stock> {
        match self {
            Live::Checked(stock) => stock.get(id).copied(),
            Live::Unconfirmed(_) => None,
        }
    }

    fn reason(&self) -> Unconfirmed {
        match self {
            Live::Checked(_) => Unconfirmed::Missing,
            Live::Unconfirmed(why) => *why,
        }
    }
}

/// Why a stock reading was not confirmed with the shop.
#[derive(Debug, Clone, Copy)]
enum Unconfirmed {
    NoCheck,
    Timeout,
    Failed,
    /// The shop answered and left this id out.
    Missing,
}

impl Unconfirmed {
    fn text(self) -> &'static str {
        match self {
            Unconfirmed::NoCheck => "no live check with the shop is configured",
            Unconfirmed::Timeout => "the shop did not answer in time",
            Unconfirmed::Failed => "the shop could not be asked",
            Unconfirmed::Missing => "the shop's answer left it out",
        }
    }
}

fn unavailable(e: DatastoreError) -> ToolError {
    ToolError::Failed {
        kind: UNAVAILABLE.into(),
        detail: e.to_string(),
    }
}

fn bad_args(detail: impl Into<String>) -> ToolError {
    ToolError::Failed {
        kind: BAD_ARGS.into(),
        detail: detail.into(),
    }
}

fn output(summary: String) -> ToolOutput {
    ToolOutput {
        summary,
        artifact: None,
        // Catalogue text is somebody else's content.
        trust: Trust::External,
    }
}

fn spec(name: &str, description: &str, args_schema: Value) -> ActionSpec {
    ActionSpec {
        name: name.into(),
        description: description.into(),
        args_schema,
        side_effect: SideEffect::Pure,
        residual_policy: Default::default(),
        dedupe_tag: None,
    }
}

// ---- arguments ----

/// A required string argument; may be empty.
fn text_arg(args: &Value, name: &str) -> Result<String, ToolError> {
    match args.get(name) {
        Some(Value::String(s)) => Ok(s.trim().to_string()),
        Some(Value::Null) | None => Err(bad_args(format!("{name} is required"))),
        Some(_) => Err(bad_args(format!("{name} must be a string"))),
    }
}

/// An optional string argument; empty reads as absent.
fn optional_text(args: &Value, name: &str) -> Result<Option<String>, ToolError> {
    match args.get(name) {
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_string())),
        Some(Value::String(_)) | Some(Value::Null) | None => Ok(None),
        Some(_) => Err(bad_args(format!("{name} must be a string"))),
    }
}

/// An optional whole, non-negative number. A model may send `5000`,
/// `5000.0` or `"5000"`; all three are 5000.
fn whole_arg(args: &Value, name: &str) -> Result<Option<u64>, ToolError> {
    let refuse = || bad_args(format!("{name} must be a whole number, 0 or more"));
    match args.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => match (n.as_u64(), n.as_f64()) {
            (Some(whole), _) => Ok(Some(whole)),
            (None, Some(f)) if f.is_finite() && f >= 0.0 && f.fract() == 0.0 => {
                // shortcut: a float above 2^64 saturates; no price is near it.
                Ok(Some(f as u64))
            }
            _ => Err(refuse()),
        },
        Some(Value::String(s)) if s.trim().is_empty() => Ok(None),
        Some(Value::String(s)) => s.trim().parse::<u64>().map(Some).map_err(|_| refuse()),
        Some(_) => Err(refuse()),
    }
}

/// Whole currency units to minor units. Saturates: a bound above every
/// price is still a bound above every price.
// shortcut: every currency is taken to have 100 minor units (true of CZK and
// EUR); a shop in JPY or KWD needs the exponent from `Currency`.
fn to_minor(whole: u64) -> u64 {
    whole.saturating_mul(100)
}

/// What `search_products` filters on, from its typed arguments.
#[derive(Debug, Default)]
struct ProductFilters {
    min_price: Option<u64>,
    max_price: Option<u64>,
    category: Option<String>,
    condition: Option<String>,
}

impl ProductFilters {
    fn read(args: &Value) -> Result<Self, ToolError> {
        Ok(Self {
            min_price: whole_arg(args, "min_price")?,
            max_price: whole_arg(args, "max_price")?,
            category: optional_text(args, "category")?,
            condition: optional_text(args, "condition")?,
        })
    }

    /// The conditions on top of `base`. Values are quoted and escaped by
    /// [`Filter`]; field names are this code's own.
    fn onto(&self, mut filter: Filter) -> Filter {
        if let Some(min) = self.min_price {
            filter = filter.at_least("price_minor", to_minor(min));
        }
        if let Some(max) = self.max_price {
            filter = filter.at_most("price_minor", to_minor(max));
        }
        if let Some(category) = &self.category {
            filter = filter.is("category", category);
        }
        if let Some(condition) = &self.condition {
            filter = filter.is("condition", condition);
        }
        filter
    }
}

fn limit_arg(args: &Value) -> Result<u32, ToolError> {
    Ok(match whole_arg(args, "limit")? {
        None => LIMIT_DEFAULT,
        Some(n) => u32::try_from(n).unwrap_or(LIMIT_MAX).clamp(1, LIMIT_MAX),
    })
}

fn kind_name(kind: InfoKind) -> &'static str {
    match kind {
        InfoKind::Faq => "faq",
        InfoKind::Policy => "policy",
        InfoKind::Page => "page",
        InfoKind::Person => "person",
    }
}

fn kind_arg(args: &Value) -> Result<Option<InfoKind>, ToolError> {
    match optional_text(args, "kind")? {
        None => Ok(None),
        Some(kind) => serde_json::from_value(json!(kind))
            .map(Some)
            .map_err(|_| bad_args("kind must be one of faq, policy, page, person")),
    }
}

// ---- text ----

/// `4404 CZK`, or `41.37 CZK` when the minor units are not zero.
fn money(amount: Money, product: &Product) -> String {
    let minor = amount.minor();
    let currency = product.currency().as_str();
    // shortcut: 100 minor units per unit, as in `to_minor`.
    match minor % 100 {
        0 => format!("{} {currency}", minor / 100),
        rest => format!("{}.{rest:02} {currency}", minor / 100),
    }
}

fn prices(product: &Product) -> String {
    let now = money(product.price(), product);
    match product.price_original() {
        Some(was) => format!("{now} (was {})", money(was, product)),
        None => now,
    }
}

/// `2026-11-28`.
fn day(at: UnixSeconds) -> String {
    let days = i64::try_from(at.get() / SECONDS_A_DAY).unwrap_or(i64::MAX);
    let (y, m, d) = nscore::civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn age(seconds: u64) -> String {
    match seconds {
        0..=119 => format!("{seconds} seconds"),
        120..=7_199 => format!("{} minutes", seconds / 60),
        7_200..=172_799 => format!("{} hours", seconds / 3_600),
        _ => format!("{} days", seconds / SECONDS_A_DAY),
    }
}

/// One line, at most `max` characters, cut between characters with `…`.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

/// How many pieces, as the shop or else the index says.
fn pieces(product: &Product, live: Option<Stock>) -> String {
    let count = match live {
        Some(Stock::Available(count)) => count,
        _ => product.quantity(),
    };
    match (count, product.availability()) {
        (Some(n), _) if n.get() == 1 => "1 piece left".into(),
        (Some(n), _) => format!("{} pieces left", n.get()),
        (None, Availability::OnOrder) => "on order".into(),
        (None, _) => "available, count not given".into(),
    }
}

/// The line saying how old the stock shown is, when the shop did not
/// confirm it. `None` when every product shown was confirmed.
fn freshness(shown: &[&Product], live: &Live, now: UnixSeconds) -> Option<String> {
    let oldest = shown
        .iter()
        .filter(|p| live.of(p.id()).is_none())
        .map(|p| p.stock_checked_at())
        .min()?;
    Some(format!(
        "Stock not confirmed with the shop just now ({}): the stock shown was read {} ago. Do not promise that it is still there.",
        live.reason().text(),
        age(now.get().saturating_sub(oldest.get())),
    ))
}

/// Lines joined, with as many whole `blocks` as fit within `cap`
/// characters. `head` is told how many blocks are shown. `head` and `tail`
/// hold none of the catalogue's text, so zero blocks always fit.
fn fit(head: impl Fn(usize) -> String, blocks: &[String], tail: &[String], cap: usize) -> String {
    let compose = |k: usize| {
        let mut lines = vec![head(k)];
        lines.extend(blocks.iter().take(k).cloned());
        lines.extend(tail.iter().cloned());
        lines.join("\n")
    };
    let mut k = blocks.len();
    loop {
        let text = compose(k);
        if k == 0 || text.chars().count() <= cap {
            return text;
        }
        k -= 1;
    }
}

fn shown_of(k: usize, all: usize) -> String {
    if k < all {
        format!("{k} shown (the rest did not fit)")
    } else {
        format!("{k} shown")
    }
}

/// One hit on offer: a line with what a customer asks first, and an excerpt.
fn hit_block(hit: &Hit<Product>, live: Option<Stock>) -> String {
    let p = &hit.doc;
    let mut line = format!("- id {}: {} | {}", p.id().as_str(), p.name(), prices(p));
    if let Some(condition) = p.condition() {
        line.push_str(&format!(" | {condition}"));
    }
    line.push_str(&format!(" | {} | {}", pieces(p, live), p.url()));
    if let Some(excerpt) = hit.excerpt.as_deref().filter(|e| !e.trim().is_empty()) {
        line.push_str(&format!("\n  {}", one_line(excerpt, EXCERPT_MAX_CHARS)));
    }
    line
}

/// One sold item: what it was and the day it went.
fn sold_block(p: &Product, at: UnixSeconds) -> String {
    format!(
        "- SOLD on {}, not available: id {}: {} | {}",
        day(at),
        p.id().as_str(),
        p.name(),
        prices(p),
    )
}

// ---- search_products ----

/// `search_products(query, max_price?, min_price?, category?, condition?,
/// limit?)`: items on offer only, checked with the shop before they are
/// shown.
pub struct SearchProducts {
    spec: ActionSpec,
    catalogue: Arc<Catalogue>,
}

impl SearchProducts {
    pub fn new(catalogue: Arc<Catalogue>) -> Self {
        Self {
            spec: spec(
                "search_products",
                "Search the shop's products on offer. Prices are in whole currency units. Returns id, name, price, condition, pieces left and link per item.",
                json!({
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "What the customer is looking for, in their words"},
                        "max_price": {"type": "integer", "description": "Highest price, whole currency units"},
                        "min_price": {"type": "integer", "description": "Lowest price, whole currency units"},
                        "category": {"type": "string", "description": "Exact category name"},
                        "condition": {"type": "string", "description": "Exact condition grade"},
                        "limit": {"type": "integer", "description": "How many items, 1 to 8 (default 5)"}
                    },
                    "required": ["query"]
                }),
            ),
            catalogue,
        }
    }
}

#[async_trait]
impl Tool for SearchProducts {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }

    async fn call(&self, args: &Value, _ctx: &ToolCtx) -> Result<ToolOutput, ToolError> {
        let query = text_arg(args, "query")?;
        let filters = ProductFilters::read(args)?;
        let limit = limit_arg(args)?;
        let c = &self.catalogue;

        let on_offer = filters.onto(Filter::new().is_not("availability", "sold_out"));
        let page = c.search_products(&query, on_offer, limit).await?;
        let hits = page.hits;
        if hits.is_empty() && page.skipped > 0 {
            return Ok(output(unreadable(page.skipped)));
        }
        if hits.is_empty() {
            let sold_filter = filters.onto(Filter::new().is("availability", "sold_out"));
            let sold = c.search_products(&query, sold_filter, SOLD_SHOWN).await?;
            let blocks: Vec<String> = sold
                .hits
                .iter()
                .filter_map(|h| Some(sold_block(&h.doc, h.doc.gone_at()?)))
                .collect();
            return Ok(output(nothing_on_offer(&blocks, 0, 0)));
        }

        let products: Vec<&Product> = hits.iter().map(|h| &h.doc).collect();
        let live = c.live_check(&products).await;
        let now = c.now();
        let (kept, gone): (Vec<&Hit<Product>>, Vec<&Hit<Product>>) = hits
            .iter()
            .partition(|h| live.of(h.doc.id()) != Some(Stock::Gone));
        if kept.is_empty() {
            let blocks: Vec<String> = gone
                .iter()
                .take(SOLD_SHOWN as usize)
                .map(|h| sold_block(&h.doc, now))
                .collect();
            // Only one page was fetched: the rest of the matches may well be
            // on offer, and the answer must not say otherwise.
            let unfetched = page.estimated_total.saturating_sub(hits.len() as u64);
            return Ok(output(nothing_on_offer(&blocks, gone.len(), unfetched)));
        }

        let blocks: Vec<String> = kept
            .iter()
            .map(|h| hit_block(h, live.of(h.doc.id())))
            .collect();
        // The service's total is an estimate; it is never below what is shown.
        let matched = page
            .estimated_total
            .saturating_sub(gone.len() as u64)
            .max(kept.len() as u64);
        let mut tail = Vec::new();
        if !gone.is_empty() {
            tail.push(format!(
                "{} more matched but the shop says they have just sold; they are left out.",
                gone.len()
            ));
        }
        let kept_products: Vec<&Product> = kept.iter().map(|h| &h.doc).collect();
        // The age line speaks for every hit; with fewer shown it may be
        // older than needed, never younger.
        if let Some(line) = freshness(&kept_products, &live, now) {
            tail.push(line);
        }
        let summary = fit(
            |k| {
                format!(
                    "{matched} items on offer match; {}.",
                    shown_of(k, blocks.len())
                )
            },
            &blocks,
            &tail,
            SEARCH_CAP,
        );
        Ok(output(summary))
    }
}

/// The answer when nothing on offer matches: the sold items that do, if any.
/// `unfetched` counts the matches past the page that was read; when there are
/// some, the answer says that more may match instead of that nothing does.
fn nothing_on_offer(sold: &[String], just_sold: usize, unfetched: u64) -> String {
    let head = if just_sold > 0 && unfetched > 0 {
        format!(
            "None of the first {just_sold} matches is on offer: they have just sold, the shop says. About {unfetched} more may match and were not looked at; a narrower search finds them."
        )
    } else if just_sold > 0 {
        format!("Nothing on offer matches: the {just_sold} items that matched have just sold, the shop says.")
    } else {
        "Nothing on offer matches.".to_string()
    };
    if sold.is_empty() {
        return head;
    }
    fit(
        |k| format!("{head} Sold recently and not available ({k} shown):"),
        sold,
        &[],
        SEARCH_CAP,
    )
}

/// The answer when the service found matches but none of them reads as a
/// product: the catalogue holds something wrong, which is not the same as
/// holding nothing.
fn unreadable(skipped: u32) -> String {
    format!(
        "{skipped} matching items are in the catalogue but could not be read; the catalogue needs a look. Say so rather than that nothing matches."
    )
}

// ---- get_product ----

/// `get_product(id)`: one item in full, sold ones included and marked sold.
pub struct GetProduct {
    spec: ActionSpec,
    catalogue: Arc<Catalogue>,
}

impl GetProduct {
    pub fn new(catalogue: Arc<Catalogue>) -> Self {
        Self {
            spec: spec(
                "get_product",
                "One product in full by its id (from search_products): every parameter, the description, condition, warranty, both prices and whether it is still available.",
                json!({
                    "type": "object",
                    "properties": {
                        "id": {"type": "string", "description": "The product's id"}
                    },
                    "required": ["id"]
                }),
            ),
            catalogue,
        }
    }
}

#[async_trait]
impl Tool for GetProduct {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }

    async fn call(&self, args: &Value, ctx: &ToolCtx) -> Result<ToolOutput, ToolError> {
        let raw = match args.get("id") {
            Some(Value::Number(n)) => n.to_string(),
            _ => text_arg(args, "id")?,
        };
        let id = ProductId::parse(&raw)
            .map_err(|_| bad_args("id must be a product id from search_products"))?;
        let c = &self.catalogue;
        // `id` is filterable since DS-6, so the search key alone can reach
        // one product by its id.
        let page = c
            .search_products("", Filter::new().is("id", id.as_str()), 1)
            .await?;
        let skipped = page.skipped;
        let Some(hit) = page.hits.into_iter().next() else {
            if skipped > 0 {
                return Ok(output(format!(
                    "The product with id {} is in the catalogue but its record could not be read; the catalogue needs a look.",
                    id.as_str()
                )));
            }
            return Ok(output(format!(
                "No product with id {} is in the catalogue: it never was, or it sold long enough ago to be removed.",
                id.as_str()
            )));
        };
        let product = hit.doc;
        let live = c.live_check(&[&product]).await;
        let lines = detail_lines(&product, &live, c.now());
        let full = lines.join("\n");
        if full.chars().count() <= DETAIL_CAP {
            return Ok(output(full));
        }
        // The whole detail is kept when a store is there; a store that
        // fails leaves the summary, which says so.
        let artifact = match &ctx.artifacts {
            Some(store) => store.put_artifact(full.into_bytes()).await.ok(),
            None => None,
        };
        let summary = cut_lines(&lines, artifact.is_some(), DETAIL_CAP);
        Ok(ToolOutput {
            summary,
            artifact,
            trust: Trust::External,
        })
    }
}

/// Every line of a product's detail, the most asked first.
fn detail_lines(p: &Product, live: &Live, now: UnixSeconds) -> Vec<String> {
    let mut lines = Vec::new();
    lines.push(match p.reference() {
        Some(code) => format!("{} (id {}, code {code})", p.name(), p.id().as_str()),
        None => format!("{} (id {})", p.name(), p.id().as_str()),
    });
    let shop_says = live.of(p.id());
    let sold = match shop_says {
        Some(stock) => stock == Stock::Gone,
        None => p.availability() == Availability::SoldOut,
    };
    lines.push(match (sold, shop_says, p.gone_at()) {
        (true, _, Some(at)) => format!("Status: SOLD on {}, not available.", day(at)),
        (true, _, None) => {
            "Status: SOLD, not available: the shop says so, checked just now.".into()
        }
        (false, Some(stock), _) => format!(
            "Status: on offer, {} (checked with the shop just now).",
            pieces(p, Some(stock))
        ),
        (false, None, _) => format!("Status: on offer, {}.", pieces(p, None)),
    });
    lines.push(format!("Price: {}", prices(p)));
    match (p.condition(), p.warranty_months()) {
        (Some(c), Some(w)) => lines.push(format!("Condition: {c}, warranty {w} months")),
        (Some(c), None) => lines.push(format!("Condition: {c}")),
        (None, Some(w)) => lines.push(format!("Warranty: {w} months")),
        (None, None) => {}
    }
    if !p.category().is_empty() {
        lines.push(format!("Category: {}", p.category().join(" > ")));
    }
    if let Some(brand) = p.manufacturer() {
        lines.push(format!("Brand: {brand}"));
    }
    lines.push(format!("Link: {}", p.url()));
    if !sold {
        if let Some(line) = freshness(&[p], live, now) {
            lines.push(line);
        }
    }
    if !p.features().is_empty() {
        lines.push("Parameters:".into());
        lines.extend(p.features().iter().map(|(k, v)| format!("- {k}: {v}")));
    }
    if !p.description().trim().is_empty() {
        lines.push("Description:".into());
        for paragraph in p.description().lines() {
            lines.extend(wrap(paragraph, DETAIL_LINE));
        }
    }
    lines
}

/// A paragraph in lines of at most `width` characters, broken between
/// words; a word longer than `width` is broken inside.
fn wrap(paragraph: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    let mut len = 0;
    for word in paragraph.split_whitespace() {
        for piece in chunks(word, width) {
            let n = piece.chars().count();
            if len > 0 && len + 1 + n > width {
                lines.push(std::mem::take(&mut line));
                len = 0;
            }
            if len > 0 {
                line.push(' ');
                len += 1;
            }
            line.push_str(&piece);
            len += n;
        }
    }
    if len > 0 {
        lines.push(line);
    }
    lines
}

fn chunks(word: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = word.chars().collect();
    chars
        .chunks(width.max(1))
        .map(|c| c.iter().collect())
        .collect()
}

/// As many whole lines as fit within `cap`, and a last line saying how many
/// did not and where they are.
fn cut_lines(lines: &[String], stored: bool, cap: usize) -> String {
    let trailer = |left: usize| {
        if stored {
            format!("[{left} more lines did not fit; the full detail is stored with this result as an artifact.]")
        } else {
            format!("[{left} more lines did not fit and are not shown.]")
        }
    };
    let mut k = lines.len();
    loop {
        let mut shown: Vec<String> = lines.iter().take(k).cloned().collect();
        shown.push(trailer(lines.len() - k));
        let text = shown.join("\n");
        if k == 0 || text.chars().count() <= cap {
            return text;
        }
        k -= 1;
    }
}

// ---- search_info ----

/// `search_info(query, kind?)`: the company's own pages, questions and
/// answers, policies and people.
pub struct SearchInfo {
    spec: ActionSpec,
    catalogue: Arc<Catalogue>,
}

impl SearchInfo {
    pub fn new(catalogue: Arc<Catalogue>) -> Self {
        Self {
            spec: spec(
                "search_info",
                "Search the company's public information: questions and answers, policies (delivery, returns, warranty), pages and contact people.",
                json!({
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "What the customer wants to know, in their words"},
                        "kind": {"type": "string", "enum": ["faq", "policy", "page", "person"], "description": "Only this kind of entry"}
                    },
                    "required": ["query"]
                }),
            ),
            catalogue,
        }
    }
}

#[async_trait]
impl Tool for SearchInfo {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }

    async fn call(&self, args: &Value, _ctx: &ToolCtx) -> Result<ToolOutput, ToolError> {
        let q = text_arg(args, "query")?;
        let mut filter = Filter::new();
        if let Some(kind) = kind_arg(args)? {
            filter = filter.is("kind", kind_name(kind));
        }
        let query = SearchQuery {
            q,
            filter,
            sort: None,
            limit: INFO_LIMIT,
            excerpt: Some(Excerpt {
                field: "text",
                words: INFO_EXCERPT_WORDS,
            }),
        };
        let c = &self.catalogue;
        let page = c
            .client
            .search::<InfoDoc>(&c.info, &query)
            .await
            .map_err(unavailable)?;
        if page.hits.is_empty() {
            return Ok(output("No information matches.".into()));
        }
        let blocks: Vec<String> = page.hits.iter().map(info_block).collect();
        let total = page.estimated_total.max(page.hits.len() as u64);
        Ok(output(fit(
            |k| format!("{total} entries match; {}.", shown_of(k, blocks.len())),
            &blocks,
            &[],
            SEARCH_CAP,
        )))
    }
}

fn info_block(hit: &Hit<InfoDoc>) -> String {
    let doc = &hit.doc;
    let mut block = format!("- [{}] {}", kind_name(doc.kind()), doc.title());
    if let Some(url) = doc.url() {
        block.push_str(&format!(" | {url}"));
    }
    let excerpt = hit.excerpt.as_deref().unwrap_or(doc.text());
    if !excerpt.trim().is_empty() {
        block.push_str(&format!(
            "\n  {}",
            one_line(excerpt, INFO_EXCERPT_MAX_CHARS)
        ));
    }
    block
}

#[cfg(test)]
mod tests;
