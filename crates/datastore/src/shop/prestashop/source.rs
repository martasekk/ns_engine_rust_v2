//! [`PrestaShopSource`]: the five questions of [`ShopSource`] put to a
//! PrestaShop Webservice. Section 2 of the plan says what each asks and why;
//! the code below follows it and names the choices it had to add.
//!
//! A failure never carries the shop's body: a bad filter is answered with PHP
//! warnings that show server paths.

use super::cursor::{Cursor, Partial, Second, ShopTime, Tally, Window, RECHECK_MAX};
use super::map::{flag, listing, map_product, shop_id, wrong_shape, Categories, StockRows};
use super::query::{
    any_of, Query, ACTIVE_FIELDS, CATEGORY_FIELDS, LIGHT_FIELDS, LINE_FIELDS, STOCK_FIELDS,
};
use super::{OrderLines, PrestaShopSettings};
use crate::contract::{Product, ProductId, Quantity, UnixSeconds};
use crate::error::DatastoreError;
use crate::shop::{
    Changes, PageToken, ProductPage, ShopSource, Skipped, SourceCursor, Stock, StockCheck,
    StockLevel, StockView,
};
use crate::transport::{
    ApiKey, AuthScheme, Method, Request, ReqwestTransport, SearchTransport, TransportFailure,
};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::OnceCell;

/// Ids in one by-id request.
const BY_ID: usize = 60;
/// Full records in one page of the full export.
const PAGE: usize = 500;
/// Full records the quick sync reads in one call.
const ALLOWANCE: usize = 500;
/// Order lines walked in one call; a cursor further behind jumps to the newest.
const LINES_MAX: usize = 500;
/// A by-id read and the order lines.
const SHORT: Duration = Duration::from_secs(10);
/// A page of full records, the stock listing, the category listing, and the
/// light listing. The light listing returns every row after the mark, so its
/// size grows with a backlog (849 rows took 9.2 s on 2026-11-26): at 10 s a
/// backlog would fail every quick sync from then on, since a failed call
/// moves no cursor.
const LONG: Duration = Duration::from_secs(60);
/// The listing of every active id.
const ACTIVE_LIST: Duration = Duration::from_secs(90);
/// The live check's limit unless its caller sets another.
const LIVE: Duration = Duration::from_millis(1_500);
/// The shop's error code for a resource the key may not read.
const NO_PERMISSION: &str = "26";
/// How far back, in days, the first call looks for the shop's newest
/// `date_upd`. Sorting every product by date gets no answer in two minutes
/// (tried on 2026-11-26), so the newest time is found by asking for what
/// changed since a bound, nearest bound first. The bound comes from the
/// importer's clock in UTC; the mark is the shop's own text.
const START_LOOKBACK_DAYS: [u32; 3] = [1, 7, 60];

/// A PrestaShop shop read through its Webservice with a GET-only key.
pub struct PrestaShopSource {
    settings: PrestaShopSettings,
    key: ApiKey,
    transport: Arc<dyn SearchTransport>,
    live_timeout: Duration,
    categories: OnceCell<Categories>,
    /// Set once the shop refuses order lines to this key; for the life of
    /// the process.
    lines_refused: AtomicBool,
}

/// One row of the light listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LightRow {
    id: u64,
    at: ShopTime,
    active: bool,
}

/// What the order lines after the last one seen said.
enum Lines {
    /// The new lines' products, and the newest line id among them.
    New {
        products: BTreeSet<u64>,
        newest: u64,
    },
    /// More than [`LINES_MAX`] lines behind: the newest line id.
    Behind(u64),
}

fn unavailable(failure: TransportFailure) -> DatastoreError {
    DatastoreError::ShopUnavailable {
        reason: match failure {
            TransportFailure::Timeout => "no answer in time".into(),
            TransportFailure::Network(e) => e,
            TransportFailure::BadBody(_) => "an answer that is not JSON".into(),
        },
    }
}

/// The code of the shop's first error, `{"errors":[{"code":26,...}]}`.
fn error_code(body: &Value) -> Option<String> {
    match body.get("errors")?.get(0)?.get("code")? {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// A contract id for a shop id.
fn product_id(number: u64) -> Result<ProductId, DatastoreError> {
    ProductId::parse(&number.to_string())
}

/// The shop's id of a contract id; `None` for one this shop cannot have.
fn number(id: &ProductId) -> Option<u64> {
    let s = id.as_str();
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok().filter(|&n| n > 0)
}

fn level(number: u64, stock: Stock) -> Result<StockLevel, DatastoreError> {
    Ok(StockLevel::new(product_id(number)?, stock))
}

/// The seconds of `rows` in the minute up to `mark`, with their tallies.
fn window_of(rows: &[LightRow], mark: ShopTime) -> Vec<Second> {
    let from = mark.minus_minute();
    let mut by_second: BTreeMap<ShopTime, Vec<u64>> = BTreeMap::new();
    for row in rows.iter().filter(|r| r.at > from && r.at <= mark) {
        by_second.entry(row.at).or_default().push(row.id);
    }
    by_second
        .into_iter()
        .map(|(at, mut ids)| {
            ids.sort_unstable();
            Second::new(at, Tally::of(&ids))
        })
        .collect()
}

/// The products, skips and ids not on offer of one batch of full records.
#[derive(Default)]
struct Mapped {
    products: Vec<Product>,
    skipped: Vec<Skipped>,
    absent: Vec<u64>,
}

impl PrestaShopSource {
    pub fn new(
        settings: PrestaShopSettings,
        key: ApiKey,
        transport: Arc<dyn SearchTransport>,
    ) -> Self {
        Self {
            settings,
            key,
            transport,
            live_timeout: LIVE,
            categories: OnceCell::new(),
            lines_refused: AtomicBool::new(false),
        }
    }

    /// Over the real network, at the settings' `url`. The transport follows
    /// no redirect: the shop's other host drops the key on its redirect, and a
    /// 3xx is reported instead.
    pub fn connect(settings: PrestaShopSettings, key: ApiKey) -> Result<Self, DatastoreError> {
        let transport = ReqwestTransport::without_redirects(settings.url())?;
        Ok(Self::new(settings, key, Arc::new(transport)))
    }

    /// The limit of the live check ([`StockCheck::stock_for`]); 1.5 s unless set.
    pub fn with_live_timeout(mut self, limit: Duration) -> Self {
        self.live_timeout = limit;
        self
    }

    async fn get(&self, query: &Query, timeout: Duration) -> Result<Value, DatastoreError> {
        let path = query.path();
        let response = self
            .transport
            .send(Request {
                method: Method::Get,
                path: &path,
                key: &self.key,
                scheme: AuthScheme::Basic,
                body: None,
                timeout,
            })
            .await
            .map_err(unavailable)?;
        let resource = query.resource();
        match response.status {
            200..=299 => Ok(response.body),
            status @ 300..=399 => Err(DatastoreError::ShopUnavailable {
                reason: format!(
                    "the shop redirected a request for {resource} (HTTP {status}); set `url` to the \
                     address it redirects to, such as its www host"
                ),
            }),
            status @ (401 | 403) => Err(DatastoreError::ShopAuth {
                code: error_code(&response.body).unwrap_or_else(|| format!("HTTP {status}")),
            }),
            status => Err(DatastoreError::ShopUnavailable {
                reason: format!("HTTP {status} on {resource}"),
            }),
        }
    }

    async fn categories(&self) -> Result<&Categories, DatastoreError> {
        self.categories
            .get_or_try_init(|| async {
                let answer = self
                    .get(&Query::new("categories", CATEGORY_FIELDS), LONG)
                    .await?;
                Categories::from_answer(&answer)
            })
            .await
    }

    /// Full records by id, [`BY_ID`] a request.
    async fn records(&self, ids: &[u64]) -> Result<Vec<Value>, DatastoreError> {
        let mut out = Vec::with_capacity(ids.len());
        for chunk in ids.chunks(BY_ID) {
            let answer = self
                .get(&Query::products().filter("id", any_of(chunk)), SHORT)
                .await?;
            let rows =
                listing(&answer, "products").ok_or_else(|| wrong_shape("product listing"))?;
            out.extend_from_slice(rows);
        }
        Ok(out)
    }

    /// Stock rows by product id, [`BY_ID`] a request.
    async fn stock_rows(
        &self,
        ids: &[u64],
        timeout: Duration,
    ) -> Result<StockRows, DatastoreError> {
        let mut rows = StockRows::default();
        for chunk in ids.chunks(BY_ID) {
            let query =
                Query::new("stock_availables", STOCK_FIELDS).filter("id_product", any_of(chunk));
            rows.absorb(StockRows::from_answer(&self.get(&query, timeout).await?)?);
        }
        Ok(rows)
    }

    /// Every stock row above zero: the complete view.
    async fn stock_listing(&self) -> Result<StockRows, DatastoreError> {
        let query = Query::new("stock_availables", STOCK_FIELDS).filter("quantity", ">[0]");
        StockRows::from_answer(&self.get(&query, LONG).await?)
    }

    /// The `active` flag by id, [`BY_ID`] a request.
    async fn active_flags(
        &self,
        ids: &[u64],
        timeout: Duration,
    ) -> Result<HashMap<u64, bool>, DatastoreError> {
        let mut flags = HashMap::with_capacity(ids.len());
        for chunk in ids.chunks(BY_ID) {
            let query = Query::new("products", ACTIVE_FIELDS).filter("id", any_of(chunk));
            let answer = self.get(&query, timeout).await?;
            for row in listing(&answer, "products").ok_or_else(|| wrong_shape("product listing"))? {
                let (Some(id), Some(active)) = (shop_id(row.get("id")), flag(row.get("active")))
                else {
                    return Err(wrong_shape("product row"));
                };
                flags.insert(id, active);
            }
        }
        Ok(flags)
    }

    /// The stock of some ids right now: the `active` flag and the stock row,
    /// the two requests sent together. Inactive, unknown or at zero is gone.
    async fn levels(
        &self,
        ids: &[u64],
        timeout: Duration,
    ) -> Result<Vec<(u64, Stock)>, DatastoreError> {
        let (flags, rows) = tokio::join!(
            self.active_flags(ids, timeout),
            self.stock_rows(ids, timeout)
        );
        let (flags, rows) = (flags?, rows?);
        Ok(ids
            .iter()
            .map(|&id| {
                let pieces = rows.pieces(id).unwrap_or(0);
                let stock = if flags.get(&id) == Some(&true) && pieces > 0 {
                    Stock::Available(Some(Quantity::new(pieces)))
                } else {
                    Stock::Gone
                };
                (id, stock)
            })
            .collect())
    }

    /// Maps full records with their stock rows.
    async fn map_records(
        &self,
        records: &[Value],
        now: UnixSeconds,
    ) -> Result<Mapped, DatastoreError> {
        let ids: Vec<u64> = records
            .iter()
            .filter_map(|r| shop_id(r.get("id")))
            .collect();
        let rows = self.stock_rows(&ids, SHORT).await?;
        let categories = self.categories().await?;
        let mut mapped = Mapped::default();
        for record in records {
            match map_product(record, &self.settings, categories, &rows, now) {
                Ok(Some(product)) => mapped.products.push(product),
                Ok(None) => mapped.absent.extend(shop_id(record.get("id"))),
                Err(skip) => mapped.skipped.push(skip),
            }
        }
        Ok(mapped)
    }

    /// Products changed after `from`, strictly: a row at `from` or before is
    /// dropped even if the shop sent it. A row with a date that is not a
    /// moment (`0000-00-00 00:00:00`) is left to the comparison.
    async fn light(
        &self,
        from: ShopTime,
        timeout: Duration,
    ) -> Result<Vec<LightRow>, DatastoreError> {
        let query = Query::new("products", LIGHT_FIELDS)
            .filter("date_upd", format!(">[{from}]"))
            .param("date", "1");
        let answer = self.get(&query, timeout).await?;
        let mut rows = Vec::new();
        for row in listing(&answer, "products").ok_or_else(|| wrong_shape("product listing"))? {
            let (Some(id), Some(active)) = (shop_id(row.get("id")), flag(row.get("active"))) else {
                return Err(wrong_shape("product row"));
            };
            let Some(at) = row
                .get("date_upd")
                .and_then(Value::as_str)
                .and_then(ShopTime::parse)
            else {
                continue;
            };
            if at > from {
                rows.push(LightRow { id, at, active });
            }
        }
        Ok(rows)
    }

    fn lines_on(&self) -> bool {
        self.settings.order_lines() == OrderLines::On && !self.lines_refused.load(Ordering::Relaxed)
    }

    /// The shop refused order lines to this key: they are off until restart.
    fn refuse_lines(&self) {
        if !self.lines_refused.swap(true, Ordering::Relaxed) {
            eprintln!(
                "datastore: the shop refuses order lines to this key (code {NO_PERMISSION}); \
                 they are not read again until restart"
            );
        }
    }

    fn is_refusal(e: &DatastoreError) -> bool {
        matches!(e, DatastoreError::ShopAuth { code } if code == NO_PERMISSION)
    }

    /// The newest order line id, `0` when the shop has none. `None` when
    /// lines are off, refused, or could not be read this time.
    async fn newest_line(&self) -> Option<u64> {
        if !self.lines_on() {
            return None;
        }
        let query = Query::new("order_details", &["id"])
            .param("sort", "[id_DESC]")
            .param("limit", "1");
        match self.get(&query, SHORT).await {
            Ok(answer) => {
                let rows = listing(&answer, "order_details")?;
                Some(rows.first().and_then(|r| shop_id(r.get("id"))).unwrap_or(0))
            }
            Err(e) => {
                if Self::is_refusal(&e) {
                    self.refuse_lines();
                }
                None
            }
        }
    }

    async fn lines_after(&self, last: u64) -> Result<Lines, DatastoreError> {
        let query = Query::new("order_details", LINE_FIELDS)
            .filter("id", format!(">[{last}]"))
            .param("sort", "[id_ASC]")
            .param("limit", (LINES_MAX + 1).to_string());
        let answer = self.get(&query, SHORT).await?;
        let rows =
            listing(&answer, "order_details").ok_or_else(|| wrong_shape("order line listing"))?;
        let mut products = BTreeSet::new();
        let mut newest = last;
        let mut count = 0;
        for row in rows {
            let id = shop_id(row.get("id")).ok_or_else(|| wrong_shape("order line"))?;
            if id <= last {
                continue;
            }
            count += 1;
            newest = newest.max(id);
            // A line without a product (id 0) points at nothing.
            products.extend(shop_id(row.get("product_id")));
        }
        if count > LINES_MAX {
            return match self.newest_line().await {
                Some(newest) => Ok(Lines::Behind(newest)),
                None => Err(DatastoreError::ShopUnavailable {
                    reason: "the newest order line could not be read".into(),
                }),
            };
        }
        Ok(Lines::New { products, newest })
    }

    /// The first call: a mark, the window up to it, the newest line, and a
    /// complete view. Reads no product.
    async fn start(&self, now: UnixSeconds) -> Result<Changes, DatastoreError> {
        let utc = ShopTime::utc(now);
        let mut bound = utc;
        let mut found = None;
        for days in START_LOOKBACK_DAYS {
            bound = utc.minus_days(days);
            let rows = self.light(bound, LONG).await?;
            if let Some(newest) = rows.iter().map(|r| r.at).max() {
                found = Some((newest, rows));
                break;
            }
        }
        // Nothing changed in the longest look back: the bound itself is a mark
        // nothing newer than which exists.
        let (mark, rows) = found.unwrap_or((bound, Vec::new()));
        let mut cursor = Cursor::new(mark);
        cursor.seconds = window_of(&rows, mark);
        cursor.line = self.newest_line().await;
        let stock = match self.stock_listing().await {
            Ok(rows) => {
                cursor.complete_at = now.get();
                StockView::Complete(
                    rows.above_zero()
                        .into_iter()
                        .map(|(id, n)| level(id, Stock::Available(Some(Quantity::new(n)))))
                        .collect::<Result<_, _>>()?,
                )
            }
            Err(_) => StockView::Partial(Vec::new()),
        };
        Ok(Changes {
            products: Vec::new(),
            skipped: Vec::new(),
            gone: Vec::new(),
            stock,
            cursor: cursor.write()?,
        })
    }

    /// Every later call: edits and new listings, order lines, and the
    /// complete view when it is due, in that order.
    async fn advance(
        &self,
        mut cursor: Cursor,
        now: UnixSeconds,
    ) -> Result<Changes, DatastoreError> {
        // Edits and new listings. Any failure here fails the call, so that no
        // cursor moves past work that was not done.
        let from = match cursor.window {
            Window::Settled => cursor.mark,
            Window::Open => cursor.mark.minus_minute(),
        };
        let rows = self.light(from, LONG).await?;
        let mut by_second: BTreeMap<ShopTime, Vec<LightRow>> = BTreeMap::new();
        for row in rows {
            by_second.entry(row.at).or_default().push(row);
        }
        for rows in by_second.values_mut() {
            rows.sort_unstable_by_key(|r| r.id);
            rows.dedup_by_key(|r| r.id);
        }
        let old_mark = cursor.mark;
        let mut look: BTreeSet<ShopTime> = by_second.keys().copied().collect();
        if cursor.window == Window::Open {
            look.extend(cursor.seconds.iter().map(|s| s.at));
        }
        let mut tallies: BTreeMap<ShopTime, Tally> =
            cursor.seconds.iter().map(|s| (s.at, s.tally())).collect();
        // A second read in parts that now holds nothing is finished.
        let mut partial = cursor.partial.filter(|p| by_second.contains_key(&p.at));
        let mut mark = old_mark;
        let mut found = false;
        let mut allowance = ALLOWANCE;
        let mut to_read: Vec<LightRow> = Vec::new();
        for at in look {
            let here = by_second.get(&at).map(Vec::as_slice).unwrap_or(&[]);
            let ids: Vec<u64> = here.iter().map(|r| r.id).collect();
            let tally = Tally::of(&ids);
            let continuing = partial.filter(|p| p.at == at);
            if at <= old_mark {
                let before = tallies.get(&at).copied().unwrap_or_else(|| Tally::of(&[]));
                if before == tally && continuing.is_none() {
                    continue;
                }
                found = true;
                if ids.is_empty() {
                    tallies.remove(&at);
                    continue;
                }
            } else {
                found = true;
            }
            if allowance == 0 {
                break;
            }
            // A second read in parts continues after its last id, unless what
            // it holds changed since: then it is read again from the start, so
            // that a late write into it is not hidden by the tally recorded at
            // its end.
            let after = continuing
                .filter(|p| p.tally() == tally)
                .map_or(0, |p| p.after);
            let remaining: Vec<LightRow> = here.iter().copied().filter(|r| r.id > after).collect();
            if remaining.len() > allowance {
                let taken = &remaining[..allowance];
                to_read.extend_from_slice(taken);
                let last = taken.last().map_or(after, |r| r.id);
                partial = Some(Partial::new(at, last, tally));
                break;
            }
            allowance -= remaining.len();
            to_read.extend(remaining);
            tallies.insert(at, tally);
            if continuing.is_some() {
                partial = None;
            }
            mark = mark.max(at);
        }
        let window_from = mark.minus_minute();
        cursor.mark = mark;
        cursor.partial = partial;
        cursor.window = if found { Window::Open } else { Window::Settled };
        cursor.seconds = tallies
            .into_iter()
            .filter(|(at, _)| *at > window_from && *at <= mark)
            .map(|(at, tally)| Second::new(at, tally))
            .collect();

        let mut gone: BTreeSet<u64> = to_read.iter().filter(|r| !r.active).map(|r| r.id).collect();
        let wanted: Vec<u64> = to_read.iter().filter(|r| r.active).map(|r| r.id).collect();
        let mut mapped = Mapped::default();
        if !wanted.is_empty() {
            let records = self.records(&wanted).await?;
            let returned: BTreeSet<u64> = records
                .iter()
                .filter_map(|r| shop_id(r.get("id")))
                .collect();
            // Listed as changed and then not returned: deleted in between.
            gone.extend(wanted.iter().filter(|id| !returned.contains(id)));
            mapped = self.map_records(&records, now).await?;
            gone.extend(mapped.absent.iter().copied());
        }

        // Order lines. A failure leaves the line and the recheck list where
        // they were, so the same lines are read on the next call.
        let mut checked: Vec<(u64, Stock)> = Vec::new();
        let mut force_complete = false;
        let mut complete_next = false;
        if !self.lines_on() {
            cursor.line = None;
            cursor.recheck.clear();
        } else if let Some(last) = cursor.line {
            match self.lines_after(last).await {
                Ok(Lines::Behind(newest)) => {
                    cursor.line = Some(newest);
                    cursor.recheck.clear();
                    force_complete = true;
                }
                Ok(Lines::New { products, newest }) => {
                    let ask: BTreeSet<u64> = products
                        .iter()
                        .chain(cursor.recheck.iter())
                        .copied()
                        .collect();
                    let ask: Vec<u64> = ask.into_iter().collect();
                    let read = if ask.is_empty() {
                        Ok(Vec::new())
                    } else {
                        self.levels(&ask, SHORT).await
                    };
                    if let Ok(levels) = read {
                        checked = levels;
                        cursor.line = Some(newest);
                        if products.len() > RECHECK_MAX {
                            // Too many to carry: the next call takes a complete
                            // view instead of reading them once more.
                            cursor.recheck.clear();
                            complete_next = true;
                        } else {
                            cursor.recheck = products.into_iter().collect();
                        }
                    }
                }
                Err(e) if Self::is_refusal(&e) => {
                    self.refuse_lines();
                    cursor.line = None;
                    cursor.recheck.clear();
                }
                Err(_) => {}
            }
        } else {
            cursor.line = self.newest_line().await;
        }

        // The complete view, read last, when it is due. A failure leaves the
        // rest of the answer standing and is tried again on the next call.
        let every = self.settings.stock_list_every().as_secs();
        let due = force_complete || now.get().saturating_sub(cursor.complete_at) >= every;
        let mut stock = None;
        if due {
            match self.stock_listing().await {
                Ok(rows) => {
                    cursor.complete_at = now.get();
                    let off: BTreeSet<u64> = checked
                        .iter()
                        .filter(|(_, s)| *s == Stock::Gone)
                        .map(|(id, _)| *id)
                        .chain(gone.iter().copied())
                        .collect();
                    let levels = rows
                        .above_zero()
                        .into_iter()
                        .filter(|(id, _)| !off.contains(id))
                        .map(|(id, n)| level(id, Stock::Available(Some(Quantity::new(n)))))
                        .collect::<Result<_, _>>()?;
                    stock = Some(StockView::Complete(levels));
                }
                Err(_) if force_complete => cursor.complete_at = 0,
                Err(_) => {}
            }
        }
        // Set after this call's own view, so that the next call takes one
        // whether or not this one did.
        if complete_next {
            cursor.complete_at = 0;
        }
        let stock = match stock {
            Some(view) => view,
            None => StockView::Partial(
                checked
                    .into_iter()
                    .map(|(id, s)| level(id, s))
                    .collect::<Result<_, _>>()?,
            ),
        };
        Ok(Changes {
            products: mapped.products,
            skipped: mapped.skipped,
            gone: gone.into_iter().map(product_id).collect::<Result<_, _>>()?,
            stock,
            cursor: cursor.write()?,
        })
    }
}

#[async_trait]
impl StockCheck for PrestaShopSource {
    async fn stock_for(&self, ids: &[ProductId]) -> Result<Vec<StockLevel>, DatastoreError> {
        let numbers: Vec<Option<u64>> = ids.iter().map(number).collect();
        let unique: Vec<u64> = numbers
            .iter()
            .flatten()
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let found: HashMap<u64, Stock> = if unique.is_empty() {
            HashMap::new()
        } else {
            self.levels(&unique, self.live_timeout)
                .await?
                .into_iter()
                .collect()
        };
        Ok(ids
            .iter()
            .zip(numbers)
            .map(|(id, n)| {
                let stock = n
                    .and_then(|n| found.get(&n).copied())
                    .unwrap_or(Stock::Gone);
                StockLevel::new(id.clone(), stock)
            })
            .collect())
    }
}

#[async_trait]
impl ShopSource for PrestaShopSource {
    async fn products_page(
        &self,
        after: Option<&PageToken>,
        now: UnixSeconds,
    ) -> Result<ProductPage, DatastoreError> {
        let offset: usize = match after {
            None => 0,
            Some(token) => {
                let t = token.as_str();
                if !t.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(DatastoreError::BadCursor);
                }
                t.parse().map_err(|_| DatastoreError::BadCursor)?
            }
        };
        let query = Query::products()
            .filter("active", "[1]")
            .param("sort", "[id_ASC]")
            .param("limit", format!("{offset},{PAGE}"));
        let answer = self.get(&query, LONG).await?;
        let records = listing(&answer, "products").ok_or_else(|| wrong_shape("product listing"))?;
        // The page is the last when the shop sent fewer rows than asked,
        // counted before any product is skipped.
        let next = if records.len() < PAGE {
            None
        } else {
            Some(PageToken::new((offset + PAGE).to_string())?)
        };
        let mapped = self.map_records(records, now).await?;
        Ok(ProductPage {
            products: mapped.products,
            skipped: mapped.skipped,
            next,
        })
    }

    async fn products(
        &self,
        ids: &[ProductId],
        now: UnixSeconds,
    ) -> Result<ProductPage, DatastoreError> {
        let wanted: Vec<u64> = ids
            .iter()
            .filter_map(number)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if wanted.is_empty() {
            return Ok(ProductPage {
                products: Vec::new(),
                skipped: Vec::new(),
                next: None,
            });
        }
        let records = self.records(&wanted).await?;
        let mapped = self.map_records(&records, now).await?;
        Ok(ProductPage {
            products: mapped.products,
            skipped: mapped.skipped,
            next: None,
        })
    }

    async fn on_offer(&self) -> Result<Vec<StockLevel>, DatastoreError> {
        // One listing of every active id, not offset pages: a sale that shifts
        // the rows between two pages could hide an id.
        let query = Query::new("products", &["id"]).filter("active", "[1]");
        let answer = self.get(&query, ACTIVE_LIST).await?;
        let mut active = BTreeSet::new();
        for row in listing(&answer, "products").ok_or_else(|| wrong_shape("product listing"))? {
            active.insert(shop_id(row.get("id")).ok_or_else(|| wrong_shape("product row"))?);
        }
        let rows = self.stock_listing().await?;
        rows.above_zero()
            .into_iter()
            .filter(|(id, _)| active.contains(id))
            .map(|(id, n)| level(id, Stock::Available(Some(Quantity::new(n)))))
            .collect()
    }

    async fn changes(
        &self,
        cursor: Option<&SourceCursor>,
        now: UnixSeconds,
    ) -> Result<Changes, DatastoreError> {
        match cursor {
            None => self.start(now).await,
            Some(cursor) => self.advance(Cursor::read(cursor)?, now).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::Currency;
    use crate::shop::prestashop::ConditionGrade;
    use crate::shop::MemorySource;
    use crate::transport::{Response, ScriptedTransport};
    use serde_json::json;
    use std::sync::Mutex;

    const PRODUCTS: &str = include_str!("../../../tests/fixtures/prestashop/products.json");
    const CATEGORIES: &str = include_str!("../../../tests/fixtures/prestashop/categories.json");
    const SHOP: &str = "https://www.repasovnik.cz";

    /// 2026-11-26 13:33:20 UTC; the shop's own time is an hour ahead.
    fn now() -> UnixSeconds {
        UnixSeconds::new(1_795_700_000)
    }

    fn later(seconds: u64) -> UnixSeconds {
        UnixSeconds::new(now().get() + seconds)
    }

    fn settings(lines: OrderLines) -> PrestaShopSettings {
        PrestaShopSettings::new(
            SHOP,
            "NS_PRESTASHOP_KEY",
            Currency::parse("CZK").unwrap(),
            SHOP,
        )
        .unwrap()
        .with_condition("new", ConditionGrade::new("A - NOVÉ", Some(24)).unwrap())
        .unwrap()
        .with_order_lines(lines)
    }

    fn key() -> ApiKey {
        ApiKey::new("KEY123").unwrap()
    }

    fn fixture(id: u64) -> Value {
        let all: Value = serde_json::from_str(PRODUCTS).unwrap();
        all["products"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == json!(id))
            .cloned()
            .unwrap()
    }

    fn ids(levels: &[StockLevel]) -> Vec<&str> {
        levels.iter().map(|l| l.id().as_str()).collect()
    }

    fn pid(s: &str) -> ProductId {
        ProductId::parse(s).unwrap()
    }

    // ---- request shapes, against the scripted transport ----

    fn scripted(
        replies: Vec<Result<Response, TransportFailure>>,
    ) -> (Arc<ScriptedTransport>, PrestaShopSource) {
        let transport = Arc::new(ScriptedTransport::new(replies));
        let source = PrestaShopSource::new(settings(OrderLines::Off), key(), transport.clone());
        (transport, source)
    }

    fn ok(body: Value) -> Result<Response, TransportFailure> {
        ScriptedTransport::reply(200, body)
    }

    #[tokio::test]
    async fn a_page_asks_for_named_fields_and_both_prices_by_offset_with_the_basic_scheme() {
        let (transport, source) = scripted(vec![
            ok(json!({"products": [fixture(187401), fixture(188525)]})),
            ok(json!({"stock_availables": [
                {"id_product": 187401, "id_product_attribute": 0, "quantity": 2},
                {"id_product": 188525, "id_product_attribute": 0, "quantity": 1}]})),
            ok(serde_json::from_str(CATEGORIES).unwrap()),
        ]);
        let page = source.products_page(None, now()).await.unwrap();
        assert_eq!(page.products.len(), 2);
        assert_eq!(page.next, None, "2 rows of 500 asked: the last page");
        let sent = transport.sent();
        assert_eq!(sent.len(), 3);
        assert!(sent.iter().all(|r| r.scheme == AuthScheme::Basic
            && r.key == "KEY123"
            && r.method == Method::Get));
        assert_eq!(
            sent[0].path,
            Query::products()
                .filter("active", "[1]")
                .param("sort", "[id_ASC]")
                .param("limit", "0,500")
                .path()
        );
        assert!(sent[0].path.contains(
            "&filter%5Bactive%5D=%5B1%5D&sort=%5Bid_ASC%5D&limit=0%2C500&output_format=JSON"
        ));
        assert_eq!(sent[0].timeout, Duration::from_secs(60));
        assert_eq!(
            sent[1].path,
            "/api/stock_availables?display=%5Bid_product%2Cid_product_attribute%2Cquantity%5D\
             &filter%5Bid_product%5D=%5B187401%7C188525%5D&output_format=JSON"
        );
        assert_eq!(sent[1].timeout, Duration::from_secs(10));
        assert_eq!(
            sent[2].path,
            "/api/categories?display=%5Bid%2Cid_parent%2Clevel_depth%2Cname%2Clink_rewrite%5D&output_format=JSON"
        );
    }

    #[tokio::test]
    async fn the_next_page_starts_at_its_offset_and_a_strange_token_is_refused() {
        let (transport, source) = scripted(vec![
            ok(json!([])),
            ok(serde_json::from_str(CATEGORIES).unwrap()),
        ]);
        let token = PageToken::new("1000").unwrap();
        let page = source.products_page(Some(&token), now()).await.unwrap();
        assert!(page.products.is_empty() && page.next.is_none());
        assert!(transport.sent()[0].path.contains("&limit=1000%2C500&"));
        for bad in ["x", "+5", "-1", "99999999999999999999999"] {
            let token = PageToken::new(bad).unwrap();
            assert_eq!(
                source.products_page(Some(&token), now()).await.unwrap_err(),
                DatastoreError::BadCursor,
                "{bad}"
            );
        }
        assert_eq!(transport.sent().len(), 2, "a refused token sends nothing");
    }

    #[tokio::test]
    async fn the_live_check_sends_one_request_to_each_resource_together_and_answers_in_order() {
        let (transport, source) = scripted(vec![
            ok(
                json!({"products": (1..=8).map(|i| json!({"id": i, "active": if i == 2 {"0"} else {"1"}})).collect::<Vec<_>>()}),
            ),
            ok(json!({"stock_availables": [
                {"id_product": 1, "id_product_attribute": 0, "quantity": 1},
                {"id_product": 2, "id_product_attribute": 0, "quantity": 4},
                {"id_product": 3, "id_product_attribute": 0, "quantity": 3},
                {"id_product": 4, "id_product_attribute": 0, "quantity": "2"},
                {"id_product": 5, "id_product_attribute": 0, "quantity": 0},
                {"id_product": 7, "id_product_attribute": 0, "quantity": -1},
                {"id_product": 8, "id_product_attribute": 0, "quantity": 1}]})),
        ]);
        let source = source.with_live_timeout(Duration::from_millis(1_500));
        let asked: Vec<ProductId> = ["8", "3", "5", "1", "7", "2", "6", "4"].map(pid).to_vec();
        let levels = source.stock_for(&asked).await.unwrap();
        assert_eq!(ids(&levels), ["8", "3", "5", "1", "7", "2", "6", "4"]);
        let pieces = |n: u32| Stock::Available(Some(Quantity::new(n)));
        let stocks: Vec<Stock> = levels.iter().map(StockLevel::stock).collect();
        assert_eq!(
            stocks,
            [
                pieces(1),
                pieces(3),
                Stock::Gone,
                pieces(1),
                Stock::Gone,
                Stock::Gone,
                Stock::Gone,
                pieces(2)
            ]
        );
        let sent = transport.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(
            sent[0].path,
            "/api/products?display=%5Bid%2Cactive%5D&filter%5Bid%5D=%5B1%7C2%7C3%7C4%7C5%7C6%7C7%7C8%5D&output_format=JSON"
        );
        assert!(sent[1].path.starts_with("/api/stock_availables?display=%5Bid_product%2Cid_product_attribute%2Cquantity%5D&filter%5Bid_product%5D=%5B1%7C2%7C3"));
        assert!(sent
            .iter()
            .all(|r| r.timeout == Duration::from_millis(1_500)));
    }

    #[tokio::test]
    async fn the_live_check_answers_every_id_asked_even_one_this_shop_cannot_have() {
        let (transport, source) = scripted(vec![
            ok(json!({"products": [{"id": 7, "active": "1"}]})),
            ok(
                json!({"stock_availables": [{"id_product": 7, "id_product_attribute": 0, "quantity": 1}]}),
            ),
        ]);
        let levels = source
            .stock_for(&[pid("7"), pid("A-1"), pid("7"), pid("007")])
            .await
            .unwrap();
        assert_eq!(ids(&levels), ["7", "A-1", "7", "007"]);
        assert_eq!(levels[1].stock(), Stock::Gone);
        assert_eq!(levels[2].stock(), levels[0].stock());
        assert_eq!(
            transport.sent().len(),
            2,
            "7 and 007 are one id to the shop"
        );
        let (transport, source) = scripted(vec![]);
        let levels = source.stock_for(&[pid("A-1")]).await.unwrap();
        assert_eq!(levels[0].stock(), Stock::Gone);
        assert!(transport.sent().is_empty(), "nothing to ask");
    }

    #[tokio::test]
    async fn failures_never_carry_the_shops_body() {
        let php = json!({"errors": [{"code": 0, "message": "Warning in /var/www/html/classes/webservice/X.php"}]});
        let cases: Vec<(Result<Response, TransportFailure>, &str)> = vec![
            (ScriptedTransport::reply(301, Value::Null), "unavailable"),
            (
                ScriptedTransport::reply(
                    401,
                    json!({"errors": [{"code": 26, "message": "No permission"}]}),
                ),
                "auth 26",
            ),
            (ScriptedTransport::reply(403, Value::Null), "auth HTTP 403"),
            (ScriptedTransport::reply(500, php.clone()), "unavailable"),
            (ScriptedTransport::reply(400, php), "unavailable"),
            (Err(TransportFailure::Timeout), "unavailable"),
            (
                Err(TransportFailure::BadBody("expected value at line 1".into())),
                "unavailable",
            ),
            (ok(json!({"something": "else"})), "unavailable"),
        ];
        for (reply, expected) in cases {
            let (_, source) = scripted(vec![reply]);
            let e = source.on_offer().await.unwrap_err();
            let shown = e.to_string();
            assert!(!shown.contains("/var/www"), "{shown}");
            match (&e, expected) {
                (DatastoreError::ShopAuth { code }, "auth 26") => assert_eq!(code, "26"),
                (DatastoreError::ShopAuth { code }, "auth HTTP 403") => {
                    assert_eq!(code, "HTTP 403")
                }
                (DatastoreError::ShopUnavailable { .. }, "unavailable") => {}
                other => panic!("{other:?} for {expected}"),
            }
        }
        let (_, source) = scripted(vec![ScriptedTransport::reply(302, Value::Null)]);
        let shown = source.on_offer().await.unwrap_err().to_string();
        assert!(
            shown.contains("redirected") && shown.contains("www host"),
            "{shown}"
        );
    }

    // ---- the fake shop: answers by resource and filter, records what was asked ----

    #[derive(Default)]
    struct Shop {
        products: BTreeMap<u64, Value>,
        stock: BTreeMap<u64, i64>,
        /// (line id, product id), ascending.
        lines: Vec<(u64, u64)>,
        refuse_lines: bool,
        fail_stock_listing: bool,
        fail_light: bool,
    }

    #[derive(Default)]
    struct FakeShop {
        shop: Mutex<Shop>,
        asked: Mutex<Vec<String>>,
    }

    fn decode(s: &str) -> String {
        let b = s.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'%' {
                out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                i += 3;
            } else {
                out.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8(out).unwrap()
    }

    fn inside(v: &str) -> &str {
        v.trim_start_matches('>')
            .trim_start_matches('[')
            .trim_end_matches(']')
    }

    impl FakeShop {
        fn with(&self, f: impl FnOnce(&mut Shop)) {
            f(&mut self.shop.lock().unwrap());
        }

        fn take_asked(&self) -> Vec<String> {
            std::mem::take(&mut self.asked.lock().unwrap())
        }

        /// A product like fixture 21429, active, with this id and date.
        fn put(&self, id: u64, at: &str, pieces: i64) {
            let mut record = fixture(21429);
            record["id"] = json!(id);
            record["date_upd"] = json!(at);
            record["active"] = json!("1");
            self.with(|s| {
                s.products.insert(id, record);
                s.stock.insert(id, pieces);
            });
        }

        fn edit(&self, id: u64, at: &str, active: bool) {
            self.with(|s| {
                let p = s.products.get_mut(&id).unwrap();
                p["date_upd"] = json!(at);
                p["active"] = json!(if active { "1" } else { "0" });
            });
        }

        fn answer(&self, path: &str) -> Response {
            let (resource, query) = path.trim_start_matches("/api/").split_once('?').unwrap();
            let params: HashMap<String, String> = query
                .split('&')
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    (decode(k), decode(v))
                })
                .collect();
            let p = |k: &str| params.get(k).map(String::as_str);
            let display: Vec<&str> = p("display")
                .map(|d| inside(d).split(',').collect())
                .unwrap_or_default();
            let shop = self.shop.lock().unwrap();
            let rows: Vec<Value> = match resource {
                "categories" => {
                    return Response {
                        status: 200,
                        body: serde_json::from_str(CATEGORIES).unwrap(),
                    }
                }
                "products" => {
                    if p("filter[date_upd]").is_some() && shop.fail_light {
                        return Response {
                            status: 500,
                            body: Value::Null,
                        };
                    }
                    let mut rows: Vec<&Value> = shop.products.values().collect();
                    if let Some(f) = p("filter[id]") {
                        let wanted: BTreeSet<u64> =
                            inside(f).split('|').map(|i| i.parse().unwrap()).collect();
                        rows.retain(|r| wanted.contains(&r["id"].as_u64().unwrap()));
                    }
                    if p("filter[active]").is_some() {
                        rows.retain(|r| r["active"] == json!("1"));
                    }
                    if let Some(f) = p("filter[date_upd]") {
                        let from = ShopTime::parse(inside(f)).unwrap();
                        rows.retain(|r| {
                            ShopTime::parse(r["date_upd"].as_str().unwrap())
                                .is_some_and(|t| t > from)
                        });
                    }
                    if let Some(limit) = p("limit") {
                        let (offset, n) = limit.split_once(',').unwrap();
                        rows = rows
                            .into_iter()
                            .skip(offset.parse().unwrap())
                            .take(n.parse().unwrap())
                            .collect();
                    }
                    rows.into_iter()
                        .map(|r| {
                            Value::Object(
                                display
                                    .iter()
                                    .map(|f| (f.to_string(), r[*f].clone()))
                                    .collect(),
                            )
                        })
                        .collect()
                }
                "stock_availables" => {
                    if p("filter[quantity]").is_some() && shop.fail_stock_listing {
                        return Response {
                            status: 503,
                            body: Value::Null,
                        };
                    }
                    let wanted: Option<BTreeSet<u64>> = p("filter[id_product]")
                        .map(|f| inside(f).split('|').map(|i| i.parse().unwrap()).collect());
                    shop.stock
                        .iter()
                        .filter(|(id, q)| wanted.as_ref().map_or(**q > 0, |w| w.contains(id)))
                        .map(|(id, q)| json!({"id_product": id, "id_product_attribute": 0, "quantity": q}))
                        .collect()
                }
                "order_details" => {
                    if shop.refuse_lines {
                        return Response {
                            status: 401,
                            body: json!({"errors": [{"code": 26, "message": "No permission"}]}),
                        };
                    }
                    if p("sort") == Some("[id_DESC]") {
                        shop.lines
                            .last()
                            .map(|(id, _)| json!({"id": id}))
                            .into_iter()
                            .collect()
                    } else {
                        let after: u64 = inside(p("filter[id]").unwrap()).parse().unwrap();
                        let limit: usize = p("limit").unwrap().parse().unwrap();
                        shop.lines
                            .iter()
                            .filter(|(id, _)| *id > after)
                            .take(limit)
                            .map(|(id, product)| json!({"id": id, "product_id": product, "product_quantity": 1}))
                            .collect()
                    }
                }
                other => panic!("unexpected resource {other}"),
            };
            let body = if rows.is_empty() {
                json!([])
            } else {
                json!({ resource: rows })
            };
            Response { status: 200, body }
        }

        /// The ids of every full record read, in the order read.
        fn full_reads(asked: &[String]) -> Vec<u64> {
            asked
                .iter()
                .filter(|a| a.starts_with("/api/products?") && a.contains("description_short"))
                .filter_map(|a| a.split("filter[id]=").nth(1))
                .flat_map(|f| {
                    inside(f.split('&').next().unwrap())
                        .split('|')
                        .map(|i| i.parse().unwrap())
                        .collect::<Vec<u64>>()
                })
                .collect()
        }
    }

    #[async_trait]
    impl SearchTransport for FakeShop {
        async fn send(&self, request: Request<'_>) -> Result<Response, TransportFailure> {
            assert_eq!(request.scheme, AuthScheme::Basic);
            self.asked.lock().unwrap().push(decode(request.path));
            Ok(self.answer(request.path))
        }
    }

    fn fake(lines: OrderLines) -> (Arc<FakeShop>, PrestaShopSource) {
        let shop = Arc::new(FakeShop::default());
        let source = PrestaShopSource::new(settings(lines), key(), shop.clone());
        (shop, source)
    }

    fn cursor_of(changes: &Changes) -> Cursor {
        Cursor::read(&changes.cursor).unwrap()
    }

    fn written(changes: &Changes) -> Vec<&str> {
        changes.products.iter().map(|p| p.id().as_str()).collect()
    }

    fn gone(changes: &Changes) -> Vec<&str> {
        changes.gone.iter().map(ProductId::as_str).collect()
    }

    fn partial(changes: &Changes) -> Vec<(&str, Stock)> {
        match &changes.stock {
            StockView::Partial(levels) => levels
                .iter()
                .map(|l| (l.id().as_str(), l.stock()))
                .collect(),
            StockView::Complete(_) => panic!("expected a partial view"),
        }
    }

    fn is_complete(changes: &Changes) -> bool {
        matches!(changes.stock, StockView::Complete(_))
    }

    // ---- the simple questions, against the fake shop ----

    #[tokio::test]
    async fn pages_end_on_a_short_raw_page_even_when_its_products_were_skipped() {
        let (shop, source) = fake(OrderLines::Off);
        for id in 1..=503 {
            shop.put(id, "2026-11-20 10:00:00", 1);
        }
        // Every product of the second page is skipped, and the first page has
        // skips too: neither changes where the pages end.
        shop.with(|s| {
            for id in 499..=503 {
                s.products.get_mut(&id).unwrap()["id_category_default"] = json!(197);
            }
        });
        let first = source.products_page(None, now()).await.unwrap();
        assert_eq!((first.products.len(), first.skipped.len()), (498, 2));
        let next = first.next.unwrap();
        assert_eq!(next.as_str(), "500");
        let second = source.products_page(Some(&next), now()).await.unwrap();
        assert_eq!((second.products.len(), second.skipped.len()), (0, 3));
        assert_eq!(second.next, None);
        // 500 ids are 9 stock requests of at most 60; the categories are read once.
        let asked = shop.take_asked();
        assert_eq!(
            asked
                .iter()
                .filter(|a| a.starts_with("/api/stock_availables"))
                .count(),
            9 + 1
        );
        assert_eq!(
            asked
                .iter()
                .filter(|a| a.starts_with("/api/categories"))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn records_by_id_are_read_sixty_a_request() {
        let (shop, source) = fake(OrderLines::Off);
        for id in 1..=61 {
            shop.put(id, "2026-11-20 10:00:00", 1);
        }
        shop.with(|s| s.products.get_mut(&61).unwrap()["active"] = json!("0"));
        let asked_ids: Vec<ProductId> = (1..=62)
            .map(|i| pid(&i.to_string()))
            .chain([pid("X")])
            .collect();
        let page = source.products(&asked_ids, now()).await.unwrap();
        assert_eq!(
            page.products.len(),
            60,
            "61 is inactive, 62 unknown, X not this shop's"
        );
        assert_eq!(page.next, None);
        let asked = shop.take_asked();
        let reads = FakeShop::full_reads(&asked);
        assert_eq!(reads, (1..=62).collect::<Vec<u64>>());
        let by_id: Vec<usize> = asked
            .iter()
            .filter(|a| a.contains("description_short"))
            .map(|a| {
                a.split("filter[id]=")
                    .nth(1)
                    .unwrap()
                    .split('&')
                    .next()
                    .unwrap()
                    .split('|')
                    .count()
            })
            .collect();
        assert_eq!(by_id, [60, 2]);
        assert_eq!(
            asked
                .iter()
                .filter(|a| a.starts_with("/api/stock_availables"))
                .count(),
            2
        );
    }

    #[tokio::test]
    async fn the_offer_is_active_ids_with_a_stock_row_above_zero() {
        let (shop, source) = fake(OrderLines::Off);
        shop.put(1, "2026-11-20 10:00:00", 2);
        shop.put(2, "2026-11-20 10:00:00", 1);
        shop.put(3, "2026-11-20 10:00:00", 0);
        shop.put(4, "2026-11-20 10:00:00", 5);
        shop.edit(4, "2026-11-20 10:00:00", false);
        shop.with(|s| {
            s.stock.insert(9, 3);
        });
        let offer = source.on_offer().await.unwrap();
        assert_eq!(ids(&offer), ["1", "2"]);
        assert_eq!(offer[0].stock(), Stock::Available(Some(Quantity::new(2))));
        let asked = shop.take_asked();
        assert_eq!(
            asked,
            [
                "/api/products?display=[id]&filter[active]=[1]&output_format=JSON",
                "/api/stock_availables?display=[id_product,id_product_attribute,quantity]&filter[quantity]=>[0]&output_format=JSON",
            ]
        );
    }

    // ---- changes ----

    /// A shop with a few products edited in the minute up to 15:30:10 shop
    /// time and 100 order lines.
    fn busy_shop(lines: OrderLines) -> (Arc<FakeShop>, PrestaShopSource) {
        let (shop, source) = fake(lines);
        shop.put(10, "2026-11-20 08:00:00", 1);
        shop.put(11, "2026-11-26 15:30:00", 1);
        shop.put(12, "2026-11-26 15:30:10", 2);
        shop.put(21, "2026-11-01 08:00:00", 1);
        shop.put(22, "2026-11-01 08:00:00", 3);
        shop.with(|s| s.lines = (1..=100).map(|i| (i, 10)).collect());
        (shop, source)
    }

    #[tokio::test]
    async fn a_first_call_takes_the_mark_the_newest_line_and_a_complete_view_and_reads_no_product()
    {
        let (shop, source) = busy_shop(OrderLines::On);
        let start = source.changes(None, now()).await.unwrap();
        assert!(start.products.is_empty() && start.gone.is_empty() && start.skipped.is_empty());
        match &start.stock {
            StockView::Complete(levels) => assert_eq!(ids(levels), ["10", "11", "12", "21", "22"]),
            StockView::Partial(_) => panic!("expected a complete view"),
        }
        let c = cursor_of(&start);
        assert_eq!(c.mark.to_string(), "2026-11-26 15:30:10");
        assert_eq!(c.window, Window::Open);
        assert_eq!(c.line, Some(100));
        assert_eq!(c.complete_at, now().get());
        assert_eq!(
            c.seconds
                .iter()
                .map(|s| s.at.to_string())
                .collect::<Vec<_>>(),
            ["2026-11-26 15:30:00", "2026-11-26 15:30:10"]
        );
        let asked = shop.take_asked();
        assert!(FakeShop::full_reads(&asked).is_empty());
        // The light listing looked back a day from the importer's clock in UTC.
        assert!(
            asked[0].contains("filter[date_upd]=>[2026-11-25 13:33:20]&date=1"),
            "{}",
            asked[0]
        );
    }

    #[tokio::test]
    async fn a_first_call_looks_further_back_when_nothing_changed_lately() {
        let (shop, source) = fake(OrderLines::Off);
        shop.put(10, "2026-11-20 08:00:00", 1);
        let start = source.changes(None, now()).await.unwrap();
        assert_eq!(cursor_of(&start).mark.to_string(), "2026-11-20 08:00:00");
        assert_eq!(cursor_of(&start).line, None, "lines are off");
        let asked = shop.take_asked();
        let light: Vec<&String> = asked
            .iter()
            .filter(|a| a.contains("filter[date_upd]"))
            .collect();
        assert_eq!(light.len(), 2);
        assert!(light[1].contains(">[2026-11-19 13:33:20]"));
        // An empty shop: the longest look back is the mark.
        let (_, source) = fake(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        assert_eq!(cursor_of(&start).mark.to_string(), "2026-09-27 13:33:20");
    }

    #[tokio::test]
    async fn a_settled_window_asks_from_the_mark_and_an_open_one_from_a_minute_before() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        shop.take_asked();
        let quiet = source.changes(Some(&start.cursor), now()).await.unwrap();
        assert!(quiet.products.is_empty() && quiet.gone.is_empty());
        assert_eq!(cursor_of(&quiet).window, Window::Settled);
        let asked = shop.take_asked();
        assert_eq!(
            asked[0],
            "/api/products?display=[id,date_upd,active]&filter[date_upd]=>[2026-11-26 15:29:10]&date=1&output_format=JSON"
        );
        let settled = source.changes(Some(&quiet.cursor), now()).await.unwrap();
        assert!(shop.take_asked()[0].contains("filter[date_upd]=>[2026-11-26 15:30:10]&"));
        // Something new opens the window again, from the new mark.
        shop.edit(10, "2026-11-26 15:31:00", true);
        let edited = source.changes(Some(&settled.cursor), now()).await.unwrap();
        assert_eq!(written(&edited), ["10"]);
        let c = cursor_of(&edited);
        assert_eq!(
            (c.mark.to_string().as_str(), c.window),
            ("2026-11-26 15:31:00", Window::Open)
        );
        source.changes(Some(&edited.cursor), now()).await.unwrap();
        assert!(shop
            .take_asked()
            .iter()
            .any(|a| a.contains("filter[date_upd]=>[2026-11-26 15:30:00]&")));
    }

    #[tokio::test]
    async fn an_unchanged_second_is_not_read_again_and_a_changed_one_is() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        // A write lands late, in a second before the mark that was read already.
        shop.put(13, "2026-11-26 15:30:00", 1);
        shop.take_asked();
        let late = source.changes(Some(&start.cursor), now()).await.unwrap();
        assert_eq!(
            FakeShop::full_reads(&shop.take_asked()),
            [11, 13],
            "15:30:00 changed; 15:30:10 did not"
        );
        assert_eq!(written(&late), ["11", "13"]);
        let c = cursor_of(&late);
        assert_eq!(
            c.mark.to_string(),
            "2026-11-26 15:30:10",
            "the mark does not move back or on"
        );
        assert_eq!(c.window, Window::Open);
        let again = source.changes(Some(&late.cursor), now()).await.unwrap();
        assert!(again.products.is_empty());
        assert!(FakeShop::full_reads(&shop.take_asked()).is_empty());
        assert_eq!(cursor_of(&again).window, Window::Settled);
    }

    #[tokio::test]
    async fn a_product_switched_off_or_out_of_stock_has_left_the_offer() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        shop.edit(21, "2026-11-26 15:31:00", false);
        shop.edit(22, "2026-11-26 15:31:00", true);
        shop.with(|s| {
            s.stock.insert(22, 0);
        });
        shop.put(23, "2026-11-26 15:31:01", 1);
        shop.with(|s| {
            s.products.remove(&23);
            s.products.insert(24, {
                let mut r = fixture(21429);
                r["id"] = json!(24);
                r["date_upd"] = json!("2026-11-26 15:31:01");
                r["active"] = json!("1");
                r
            });
        });
        shop.take_asked();
        let changes = source.changes(Some(&start.cursor), now()).await.unwrap();
        assert!(changes.products.is_empty());
        // 21 is inactive in the listing and not read; 22 and 24 are read and
        // have no stock row above zero.
        assert_eq!(gone(&changes), ["21", "22", "24"]);
        assert_eq!(FakeShop::full_reads(&shop.take_asked()), [22, 24]);
    }

    #[tokio::test]
    async fn twelve_hundred_rows_in_one_second_are_read_in_three_calls_without_repeat_or_gap() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        for id in 1_001..=2_200 {
            shop.put(id, "2026-11-26 15:30:15", 1);
        }
        let mut cursor = start.cursor;
        let mut seen = Vec::new();
        for (call, expected) in [500, 500, 200].into_iter().enumerate() {
            let changes = source.changes(Some(&cursor), now()).await.unwrap();
            assert_eq!(changes.products.len(), expected, "call {call}");
            seen.extend(
                changes
                    .products
                    .iter()
                    .map(|p| p.id().as_str().parse::<u64>().unwrap()),
            );
            let c = cursor_of(&changes);
            let mark = c.mark.to_string();
            if call < 2 {
                assert_eq!(
                    mark, "2026-11-26 15:30:10",
                    "not past a second read in part"
                );
                assert!(c.partial.is_some());
            } else {
                assert_eq!(mark, "2026-11-26 15:30:15");
                assert_eq!(c.partial, None);
            }
            cursor = changes.cursor;
        }
        assert_eq!(seen, (1_001..=2_200).collect::<Vec<u64>>());
        let after = source.changes(Some(&cursor), now()).await.unwrap();
        assert!(after.products.is_empty());
    }

    #[tokio::test]
    async fn a_second_that_changes_while_read_in_parts_is_read_again_from_its_start() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        for id in 1_001..=1_600 {
            shop.put(id, "2026-11-26 15:30:15", 1);
        }
        let first = source.changes(Some(&start.cursor), now()).await.unwrap();
        assert_eq!(first.products.len(), 500);
        // A late write with a low id lands in that same second.
        shop.put(500, "2026-11-26 15:30:15", 1);
        let mut cursor = first.cursor;
        let mut seen = BTreeSet::new();
        for _ in 0..3 {
            let changes = source.changes(Some(&cursor), now()).await.unwrap();
            seen.extend(
                changes
                    .products
                    .iter()
                    .map(|p| p.id().as_str().parse::<u64>().unwrap()),
            );
            cursor = changes.cursor;
        }
        assert!(seen.contains(&500));
        assert!(seen.contains(&1_600));
        assert_eq!(
            cursor_of(&changes_now(&source, &cursor).await)
                .mark
                .to_string(),
            "2026-11-26 15:30:15"
        );
    }

    async fn changes_now(source: &PrestaShopSource, cursor: &SourceCursor) -> Changes {
        source.changes(Some(cursor), now()).await.unwrap()
    }

    #[tokio::test]
    async fn new_order_lines_give_a_partial_view_of_their_products_read_once_more_next_time() {
        let (shop, source) = busy_shop(OrderLines::On);
        let start = source.changes(None, now()).await.unwrap();
        // Two sales: 21's last piece (switched off), one of 22's three.
        shop.with(|s| {
            s.lines.push((101, 21));
            s.lines.push((102, 22));
            s.lines.push((103, 0));
            s.stock.insert(22, 2);
        });
        shop.edit(21, "2026-11-01 08:00:00", false);
        shop.take_asked();
        let sold = source.changes(Some(&start.cursor), now()).await.unwrap();
        assert_eq!(
            partial(&sold),
            [
                ("21", Stock::Gone),
                ("22", Stock::Available(Some(Quantity::new(2))))
            ]
        );
        assert!(
            sold.products.is_empty() && sold.gone.is_empty(),
            "the line says nothing else"
        );
        let c = cursor_of(&sold);
        assert_eq!((c.line, c.recheck.clone()), (Some(103), vec![21, 22]));
        let asked = shop.take_asked();
        assert!(asked.iter().any(|a| a == "/api/order_details?display=[id,product_id,product_quantity]&filter[id]=>[100]&sort=[id_ASC]&limit=501&output_format=JSON"));
        // The next call reads them once more, with no new line.
        let again = source.changes(Some(&sold.cursor), now()).await.unwrap();
        assert_eq!(ids_of(&partial(&again)), ["21", "22"]);
        assert!(cursor_of(&again).recheck.is_empty());
        // And then nothing: `[]` is no lines.
        let quiet = source.changes(Some(&again.cursor), now()).await.unwrap();
        assert!(partial(&quiet).is_empty());
        assert_eq!(cursor_of(&quiet).line, Some(103));
    }

    fn ids_of<'a>(levels: &[(&'a str, Stock)]) -> Vec<&'a str> {
        levels.iter().map(|(id, _)| *id).collect()
    }

    #[tokio::test]
    async fn more_products_on_lines_than_the_cursor_carries_ask_for_a_complete_view_next_time() {
        let (shop, source) = busy_shop(OrderLines::On);
        let start = source.changes(None, now()).await.unwrap();
        shop.with(|s| s.lines.extend((101..=201).map(|i| (i, 1_000 + i))));
        let busy = source
            .changes(Some(&start.cursor), later(10))
            .await
            .unwrap();
        assert_eq!(partial(&busy).len(), 101);
        let c = cursor_of(&busy);
        assert!(c.recheck.is_empty());
        assert_eq!(c.complete_at, 0);
        let next = source.changes(Some(&busy.cursor), later(20)).await.unwrap();
        assert!(
            is_complete(&next),
            "the second read of 101 products, as one complete view"
        );
        assert_eq!(cursor_of(&next).complete_at, later(20).get());
    }

    #[tokio::test]
    async fn a_refusal_of_order_lines_turns_them_off_without_failing_the_call() {
        let (shop, source) = busy_shop(OrderLines::On);
        let start = source.changes(None, now()).await.unwrap();
        shop.with(|s| s.refuse_lines = true);
        shop.edit(10, "2026-11-26 15:31:00", true);
        let refused = source.changes(Some(&start.cursor), now()).await.unwrap();
        assert_eq!(written(&refused), ["10"], "the rest of the call stands");
        assert_eq!(cursor_of(&refused).line, None);
        shop.with(|s| s.refuse_lines = false);
        shop.take_asked();
        source.changes(Some(&refused.cursor), now()).await.unwrap();
        assert!(
            !shop
                .take_asked()
                .iter()
                .any(|a| a.starts_with("/api/order_details")),
            "off for the life of the source"
        );
    }

    #[tokio::test]
    async fn a_cursor_more_than_500_lines_behind_jumps_to_the_newest_with_a_complete_view() {
        let (shop, source) = busy_shop(OrderLines::On);
        let start = source.changes(None, later(0)).await.unwrap();
        shop.with(|s| s.lines.extend((101..=601).map(|i| (i, 21))));
        let behind = source
            .changes(Some(&start.cursor), later(60))
            .await
            .unwrap();
        assert!(is_complete(&behind));
        let c = cursor_of(&behind);
        assert_eq!(
            (c.line, c.recheck.len(), c.complete_at),
            (Some(601), 0, later(60).get())
        );
    }

    #[tokio::test]
    async fn a_complete_view_comes_when_none_was_taken_for_five_minutes() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        let early = source
            .changes(Some(&start.cursor), later(299))
            .await
            .unwrap();
        assert!(!is_complete(&early));
        shop.edit(12, "2026-11-26 15:31:00", false);
        let due = source
            .changes(Some(&early.cursor), later(300))
            .await
            .unwrap();
        match &due.stock {
            // 12 went inactive in this call: not listed although its row is 2.
            StockView::Complete(levels) => assert_eq!(ids(levels), ["10", "11", "21", "22"]),
            StockView::Partial(_) => panic!("expected a complete view"),
        }
        assert_eq!(cursor_of(&due).complete_at, later(300).get());
    }

    #[tokio::test]
    async fn a_failed_stock_listing_leaves_the_rest_of_the_answer_standing() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        shop.with(|s| s.fail_stock_listing = true);
        shop.edit(10, "2026-11-26 15:31:00", true);
        let failed = source
            .changes(Some(&start.cursor), later(300))
            .await
            .unwrap();
        assert_eq!(written(&failed), ["10"]);
        assert!(!is_complete(&failed));
        assert_eq!(cursor_of(&failed).complete_at, now().get());
        shop.with(|s| s.fail_stock_listing = false);
        let retried = source
            .changes(Some(&failed.cursor), later(301))
            .await
            .unwrap();
        assert!(is_complete(&retried), "tried again on the next call");
    }

    #[tokio::test]
    async fn a_failed_light_listing_fails_the_call() {
        let (shop, source) = busy_shop(OrderLines::Off);
        let start = source.changes(None, now()).await.unwrap();
        shop.with(|s| s.fail_light = true);
        assert!(matches!(
            source.changes(Some(&start.cursor), now()).await,
            Err(DatastoreError::ShopUnavailable { .. })
        ));
    }

    #[tokio::test]
    async fn a_cursor_from_elsewhere_is_bad() {
        let (_, source) = busy_shop(OrderLines::Off);
        let memory = MemorySource::new(Vec::new()).unwrap();
        let foreign = memory.changes(None, now()).await.unwrap().cursor;
        assert_eq!(
            source.changes(Some(&foreign), now()).await.unwrap_err(),
            DatastoreError::BadCursor
        );
    }
}
