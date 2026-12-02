//! The four decisions of a sync, as pure functions.
//!
//! Each takes the index's state as an input and returns what to write; none
//! calls a source or the index, and none reads a clock (`now` is handed in).
//! Section 2 of the plan is the specification: layer 1 for [`merge`], layer 2
//! for [`compare`], layer 3 for [`quick`], and the swap guard of layer 1 for
//! [`swap_guard`].
//!
//! Three rules hold in all of them:
//! - An item is **on offer** when the index does not have it as `sold_out`.
//! - A stock reading never puts an item on offer; only a full product record
//!   does. A sold item the shop lists again is fetched, not patched.
//! - A sold item is never marked sold again: that would move its `gone_at`
//!   and so its retention.

use crate::contract::{
    Availability, Product, ProductFields, ProductId, Quantity, StockPatch, UnixSeconds,
};
use crate::error::DatastoreError;
use crate::shop::{Changes, Skipped, SourceCursor, Stock, StockLevel, StockView};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const SECONDS_A_DAY: u64 = 86_400;

/// The fields of a stored product that the decisions read, and the `fields`
/// to ask the index for when its state is read.
pub const STATE_FIELDS: [&str; 4] = ["id", "availability", "quantity", "gone_at"];

/// One stored product as the decisions see it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IndexedStock {
    pub id: ProductId,
    pub availability: Availability,
    /// A field the stored document lacks reads as none.
    #[serde(default)]
    pub quantity: Option<Quantity>,
    #[serde(default)]
    pub gone_at: Option<UnixSeconds>,
}

impl IndexedStock {
    pub fn is_on_offer(&self) -> bool {
        self.availability != Availability::SoldOut
    }

    fn of(product: &Product) -> Self {
        Self {
            id: product.id().clone(),
            availability: product.availability(),
            quantity: product.quantity(),
            gone_at: product.gone_at(),
        }
    }

    fn sold(&mut self, at: UnixSeconds) {
        self.availability = Availability::SoldOut;
        self.quantity = Some(Quantity::new(0));
        self.gone_at = Some(at);
    }
}

/// What the index holds, one entry per id. Read whole before a decision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexState {
    items: BTreeMap<ProductId, IndexedStock>,
}

impl IndexState {
    /// Of two entries with one id, the later is kept.
    pub fn new(items: impl IntoIterator<Item = IndexedStock>) -> Self {
        Self {
            items: items
                .into_iter()
                .map(|item| (item.id.clone(), item))
                .collect(),
        }
    }

    pub fn get(&self, id: &ProductId) -> Option<&IndexedStock> {
        self.items.get(id)
    }

    /// Every id the index holds, on offer or sold.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn on_offer(&self) -> usize {
        self.items.values().filter(|i| i.is_on_offer()).count()
    }
}

/// How long a sold item stays in the index (`keep_sold_days`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeepSold {
    days: u32,
}

impl KeepSold {
    pub fn days(days: u32) -> Self {
        Self { days }
    }

    /// With one day or more, a sold item whose `gone_at` is below this has
    /// expired. With zero days every sold item has (D10: 0 removes at once),
    /// including one marked sold at `now`, which is not below it.
    pub fn cutoff(self, now: UnixSeconds) -> UnixSeconds {
        UnixSeconds::new(
            now.get()
                .saturating_sub(u64::from(self.days) * SECONDS_A_DAY),
        )
    }

    fn expired(self, gone_at: Option<UnixSeconds>, now: UnixSeconds) -> bool {
        gone_at.is_some_and(|at| self.days == 0 || at < self.cutoff(now))
    }

    /// An item a decision marks sold at `now` has expired at once.
    fn expires_at_once(self, now: UnixSeconds) -> bool {
        self.expired(Some(now), now)
    }
}

/// Whether a guard may be overridden (`--force`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Force {
    No,
    Yes,
}

/// Why a guard stopped a write. A decision, not a failure: the importer logs
/// it and carries on with what it may still do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The source offered nothing at all.
    NothingOffered,
    /// The source offered fewer than half of what the index has on offer.
    TooFewOffered { offered: usize, on_offer: usize },
    /// The answer would mark more than half of the items on offer sold.
    TooManySold { would_sell: usize, on_offer: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Proceed,
    Refuse(Refusal),
}

/// The swap guard of the full sync: `offered` items on offer in the new index
/// against `on_offer` in the current one. Refused when the source offered
/// nothing, or fewer than half, unless forced. Exactly half passes.
pub fn swap_guard(offered: usize, on_offer: usize, force: Force) -> Verdict {
    if force == Force::Yes {
        return Verdict::Proceed;
    }
    if offered == 0 {
        Verdict::Refuse(Refusal::NothingOffered)
    } else if offered.saturating_mul(2) < on_offer {
        Verdict::Refuse(Refusal::TooFewOffered { offered, on_offer })
    } else {
        Verdict::Proceed
    }
}

/// More than half of `on_offer` would be marked sold.
fn too_many_sold(would_sell: usize, on_offer: usize, force: Force) -> Option<Refusal> {
    (force == Force::No && would_sell.saturating_mul(2) > on_offer).then_some(
        Refusal::TooManySold {
            would_sell,
            on_offer,
        },
    )
}

/// The new index of a full sync, and what it took to build.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// Every document of the new index, by id.
    pub documents: Vec<Product>,
    /// Ids the listing has on offer and the export missed: to be read from
    /// the shop by id. Until they are, each keeps the old index's record, if
    /// there was one. The importer reads them, adds them to the export and
    /// merges once more; that answer is the one written, and an id it still
    /// lists here is one the shop did not return.
    pub to_fetch: Vec<ProductId>,
    pub counts: MergeCounts,
}

/// What a full sync did, for its log line and its guard.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeCounts {
    /// On offer in the old index.
    pub old_on_offer: usize,
    /// On offer in the new index: what the swap guard weighs.
    pub on_offer: usize,
    /// Export entries dropped because the export held their id already.
    pub exported_twice: usize,
    /// Exported ids the listing did not have on offer, written as sold.
    pub not_listed: usize,
    /// Items on offer in the old index (or in the export) that the shop no
    /// longer offers, now sold.
    pub newly_sold: usize,
    /// Sold items carried over inside the retention.
    pub sold_kept: usize,
    /// Sold items left out because the retention is over.
    pub sold_dropped: usize,
}

/// The full-sync merge (section 2, layer 1).
///
/// `old` is every full record of the current index (empty on a first sync),
/// `export` the products the source exported, in the order it gave them, and
/// `listing` the ids on offer, taken after the export's last page.
/// - An id exported twice is written once: the later copy, the fresher read.
/// - An exported id the listing lacks is written as sold, with the export's
///   record; it keeps an older `gone_at` the old index had for it.
/// - An id listed and not exported goes to `to_fetch`, and keeps its old
///   record meanwhile; a sold one stays sold.
/// - An item the old index had on offer that is neither listed nor exported
///   is carried over as sold, noticed at `now`. A sold item is carried over
///   while inside `keep`, and dropped after; with zero days, one this merge
///   marks sold is dropped at once.
/// - Where the export and an old record name the same id, the export wins.
///
/// The listing decides only what is on offer; the counts are the export's.
pub fn merge(
    old: &[Product],
    export: Vec<Product>,
    listing: &[StockLevel],
    now: UnixSeconds,
    keep: KeepSold,
) -> Result<Merged, DatastoreError> {
    let listed: BTreeSet<&ProductId> = listing
        .iter()
        .filter(|level| level.stock() != Stock::Gone)
        .map(StockLevel::id)
        .collect();
    let old: BTreeMap<&ProductId, &Product> = old.iter().map(|p| (p.id(), p)).collect();
    let mut counts = MergeCounts {
        old_on_offer: old
            .values()
            .filter(|p| p.availability() != Availability::SoldOut)
            .count(),
        ..MergeCounts::default()
    };

    let mut exported: BTreeMap<ProductId, Product> = BTreeMap::new();
    for product in export {
        if exported.insert(product.id().clone(), product).is_some() {
            counts.exported_twice += 1;
        }
    }

    // Every id exported or listed; the last loop handles only the others.
    let mut handled: BTreeSet<ProductId> = BTreeSet::new();
    let mut documents: BTreeMap<ProductId, Product> = BTreeMap::new();
    for (id, product) in exported {
        handled.insert(id.clone());
        if listed.contains(&id) {
            documents.insert(id, product);
            continue;
        }
        counts.not_listed += 1;
        let earlier = old
            .get(&id)
            .filter(|p| p.availability() == Availability::SoldOut)
            .and_then(|p| p.gone_at());
        let gone_at = earlier.unwrap_or(now);
        if keep.expired(Some(gone_at), now) {
            counts.sold_dropped += 1;
            continue;
        }
        if earlier.is_some() {
            counts.sold_kept += 1;
        } else {
            counts.newly_sold += 1;
        }
        let sold = sold_record(&product, gone_at, now)?;
        documents.insert(id, sold);
    }

    let mut to_fetch = Vec::new();
    for id in listed {
        if !handled.insert(id.clone()) {
            continue;
        }
        to_fetch.push(id.clone());
        let Some(record) = old.get(id) else {
            continue;
        };
        // A listing alone never puts a sold item on offer: it stays sold,
        // and expires like any other, until the fetch brings its record.
        if record.availability() == Availability::SoldOut {
            if keep.expired(record.gone_at(), now) {
                counts.sold_dropped += 1;
                continue;
            }
            counts.sold_kept += 1;
        }
        documents.insert(id.clone(), (*record).clone());
    }

    for (id, record) in &old {
        if handled.contains(*id) {
            continue;
        }
        if record.availability() != Availability::SoldOut {
            if keep.expires_at_once(now) {
                counts.sold_dropped += 1;
            } else {
                counts.newly_sold += 1;
                documents.insert((*id).clone(), sold_record(record, now, now)?);
            }
        } else if keep.expired(record.gone_at(), now) {
            counts.sold_dropped += 1;
        } else {
            counts.sold_kept += 1;
            documents.insert((*id).clone(), (*record).clone());
        }
    }

    counts.on_offer = documents
        .values()
        .filter(|p| p.availability() != Availability::SoldOut)
        .count();
    Ok(Merged {
        documents: documents.into_values().collect(),
        to_fetch,
        counts,
    })
}

/// `product` as sold since `gone_at`, written at `now`. The stock fields are
/// those of [`StockPatch::sold_out`].
fn sold_record(
    product: &Product,
    gone_at: UnixSeconds,
    now: UnixSeconds,
) -> Result<Product, DatastoreError> {
    if product.availability() == Availability::SoldOut && product.gone_at() == Some(gone_at) {
        return Ok(product.clone());
    }
    let mut fields = ProductFields::from(product.clone());
    fields.availability = Availability::SoldOut;
    fields.quantity = Some(Quantity::new(0));
    fields.gone_at = Some(gone_at);
    fields.updated_at = now;
    fields.stock_checked_at = now;
    Product::try_from(fields)
}

/// What one stock reading means for one item the index has on offer.
enum Reading {
    /// The index already says this: only the stamp moves.
    Same,
    Changed(StockPatch),
    Sold(StockPatch),
}

fn read(item: &IndexedStock, stock: Stock, now: UnixSeconds) -> Reading {
    let id = item.id.clone();
    let in_stock = item.availability == Availability::InStock;
    match stock {
        // A count of zero cannot reach here (`StockLevel::new`); were it to,
        // the patch refuses it and the item reads as sold.
        Stock::Available(Some(pieces)) => match StockPatch::in_stock(id.clone(), pieces, now) {
            Err(_) => Reading::Sold(StockPatch::sold_out(id, now)),
            Ok(_) if in_stock && item.quantity == Some(pieces) => Reading::Same,
            Ok(patch) => Reading::Changed(patch),
        },
        Stock::Available(None) => {
            if in_stock && item.quantity.is_none() {
                Reading::Same
            } else {
                Reading::Changed(StockPatch::available(id, now))
            }
        }
        Stock::Gone => Reading::Sold(StockPatch::sold_out(id, now)),
    }
}

fn levels(levels: &[StockLevel]) -> BTreeMap<&ProductId, Stock> {
    levels.iter().map(|l| (l.id(), l.stock())).collect()
}

/// The outcome of a comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Comparison {
    Apply(ComparisonDiff),
    /// Refused whole: nothing of it is written.
    Refused(Refusal),
}

/// What a comparison writes, in no particular order among the groups.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComparisonDiff {
    /// On offer in the shop, and new to the index or sold in it: to be read
    /// in full and written whole.
    pub to_fetch: Vec<ProductId>,
    /// Items on offer whose count or availability changed.
    pub changes: Vec<StockPatch>,
    /// Items on offer the shop no longer offers.
    pub sold: Vec<StockPatch>,
    /// Items on offer confirmed as the index has them: `stock_checked_at`
    /// moves to `now` (Q13).
    pub restamps: Vec<StockPatch>,
    /// Sold items past the retention, to delete after the patches. With
    /// zero days this includes every item in `sold`.
    pub expired: Vec<ProductId>,
    /// With one day or more, the `gone_at` below which a sold item has
    /// expired; with zero days every sold item has ([`KeepSold::cutoff`]).
    pub cutoff: UnixSeconds,
}

/// The comparison diff (section 2, layer 2): the index's state against the
/// complete set of ids the shop has on offer. `skipped` are the ids the last
/// full sync could not map; they are not fetched again until the next one.
/// Refused whole when it would mark more than half of the items on offer
/// sold, unless forced.
pub fn compare(
    state: &IndexState,
    on_offer: &[StockLevel],
    skipped: &BTreeSet<ProductId>,
    now: UnixSeconds,
    keep: KeepSold,
    force: Force,
) -> Comparison {
    let shop = levels(on_offer);
    let mut diff = ComparisonDiff {
        to_fetch: Vec::new(),
        changes: Vec::new(),
        sold: Vec::new(),
        restamps: Vec::new(),
        expired: Vec::new(),
        cutoff: keep.cutoff(now),
    };
    for (id, item) in &state.items {
        let listed = shop.get(id).copied().filter(|s| *s != Stock::Gone);
        match (item.is_on_offer(), listed) {
            (true, Some(stock)) => match read(item, stock, now) {
                Reading::Same => diff.restamps.push(StockPatch::checked(id.clone(), now)),
                Reading::Changed(patch) => diff.changes.push(patch),
                Reading::Sold(patch) => {
                    diff.sold.push(patch);
                    if keep.expires_at_once(now) {
                        diff.expired.push(id.clone());
                    }
                }
            },
            (true, None) => {
                diff.sold.push(StockPatch::sold_out(id.clone(), now));
                if keep.expires_at_once(now) {
                    diff.expired.push(id.clone());
                }
            }
            (false, Some(_)) => {
                if !skipped.contains(id) {
                    diff.to_fetch.push(id.clone());
                }
            }
            (false, None) => {
                if keep.expired(item.gone_at, now) {
                    diff.expired.push(id.clone());
                }
            }
        }
    }
    for (id, stock) in &shop {
        if *stock != Stock::Gone && state.get(id).is_none() && !skipped.contains(*id) {
            diff.to_fetch.push((*id).clone());
        }
    }
    match too_many_sold(diff.sold.len(), state.on_offer(), force) {
        Some(refusal) => Comparison::Refused(refusal),
        None => Comparison::Apply(diff),
    }
}

/// What the stock view of one quick-sync answer came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewOutcome {
    Partial,
    Complete,
    /// A complete view that would have marked more than half sold. None of
    /// it is written; the rest of the answer is, and the cursor still moves.
    Refused(Refusal),
}

/// What one quick-sync answer writes, in this order: `products`, then
/// `gone`, then `stock`. Each group waits for the one before it, so that
/// where a product record and the view disagree, the view wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickWrites {
    /// New and edited products, written whole. An id the same answer
    /// reports gone is not among them.
    pub products: Vec<Product>,
    /// Items the source reported gone that the index had on offer before
    /// this answer, including one the answer also sent as a product.
    pub gone: Vec<StockPatch>,
    /// What the stock view changed or confirmed.
    pub stock: Vec<StockPatch>,
    pub view: ViewOutcome,
    /// Sold items past the retention, to delete after the writes above.
    /// With zero days this includes every item this answer marks sold.
    pub expired: Vec<ProductId>,
    /// With one day or more, the `gone_at` below which a sold item has
    /// expired; with zero days every sold item has ([`KeepSold::cutoff`]).
    pub cutoff: UnixSeconds,
    /// What the source could not map, for the log.
    pub skipped: Vec<Skipped>,
    /// To store once every write above has succeeded.
    pub cursor: SourceCursor,
}

/// The quick diff (section 2, layer 3): the index's state and one answer of
/// the source's `changes`.
/// - The products are written whole (a newly active listing, an edit, a sold
///   item back on offer); of two with one id, the later. A product whose id
///   the same answer reports gone is not written.
/// - A gone id the index has on offer is marked sold; for an id also sent as
///   a product, what counts is the index before this answer.
/// - The view is applied last. A partial view touches only the ids it names;
///   a complete view also marks sold every item on offer it does not list,
///   and is refused when its marks and the gone marks together would be more
///   than half of what is on offer after the products and before the gone.
/// - No write goes to an id the index does not hold (or this answer does not
///   write), and a stock reading never puts a sold item back on offer.
/// - A named item whose reading is what the index has is restamped, unless
///   this answer wrote it whole a moment ago.
pub fn quick(
    state: &IndexState,
    changes: Changes,
    now: UnixSeconds,
    keep: KeepSold,
) -> QuickWrites {
    let reported_gone: BTreeSet<&ProductId> = changes.gone.iter().collect();
    let mut held = state.items.clone();
    let mut products: BTreeMap<ProductId, Product> = BTreeMap::new();
    for product in changes.products {
        if reported_gone.contains(product.id()) {
            continue;
        }
        held.insert(product.id().clone(), IndexedStock::of(&product));
        products.insert(product.id().clone(), product);
    }

    let on_offer = held.values().filter(|i| i.is_on_offer()).count();
    let mut gone = Vec::new();
    for id in &changes.gone {
        if let Some(item) = held.get_mut(id).filter(|i| i.is_on_offer()) {
            item.sold(now);
            gone.push(StockPatch::sold_out(id.clone(), now));
        }
    }

    let (named, complete) = match &changes.stock {
        StockView::Partial(view) => (levels(view), false),
        StockView::Complete(view) => (levels(view), true),
    };
    let mut stock = Vec::new();
    let mut view_sold = Vec::new();
    for item in held.values().filter(|i| i.is_on_offer()) {
        let reading = match named.get(&item.id) {
            Some(level) => read(item, *level, now),
            None if complete => Reading::Sold(StockPatch::sold_out(item.id.clone(), now)),
            None => continue,
        };
        match reading {
            Reading::Same if products.contains_key(&item.id) => {}
            Reading::Same => stock.push(StockPatch::checked(item.id.clone(), now)),
            Reading::Changed(patch) => stock.push(patch),
            Reading::Sold(patch) => {
                view_sold.push(item.id.clone());
                stock.push(patch);
            }
        }
    }
    let would_sell = gone.len() + view_sold.len();
    let view = match (complete, too_many_sold(would_sell, on_offer, Force::No)) {
        (true, Some(refusal)) => {
            stock.clear();
            view_sold.clear();
            ViewOutcome::Refused(refusal)
        }
        (true, None) => ViewOutcome::Complete,
        (false, _) => ViewOutcome::Partial,
    };
    for id in &view_sold {
        if let Some(item) = held.get_mut(id) {
            item.sold(now);
        }
    }

    let expired = held
        .values()
        .filter(|i| !i.is_on_offer() && keep.expired(i.gone_at, now))
        .map(|i| i.id.clone())
        .collect();
    QuickWrites {
        products: products.into_values().collect(),
        gone,
        stock,
        view,
        expired,
        cutoff: keep.cutoff(now),
        skipped: changes.skipped,
        cursor: changes.cursor,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const DAY: u64 = 86_400;
    const NOW: u64 = 1_795_000_000;

    fn now() -> UnixSeconds {
        UnixSeconds::new(NOW)
    }

    fn keep() -> KeepSold {
        KeepSold::days(7)
    }

    fn id(s: &str) -> ProductId {
        ProductId::parse(s).unwrap()
    }

    fn record(id: &str, name: &str, stock: serde_json::Value) -> Product {
        let mut fields = json!({
            "v": 1, "id": id, "reference": null, "name": name, "description": "",
            "price_minor": 10_000, "price_original_minor": null, "currency": "CZK",
            "condition": null, "warranty_months": null, "category": ["Zboží"],
            "manufacturer": null, "features": {},
            "url": format!("https://shop.example/{id}.html"),
            "updated_at": NOW - DAY, "stock_checked_at": NOW - DAY,
        });
        for (k, v) in stock.as_object().unwrap() {
            fields[k] = v.clone();
        }
        serde_json::from_value(fields).unwrap()
    }

    /// On offer with `pieces`.
    fn product(id: &str, pieces: u32) -> Product {
        record(
            id,
            "Lampa",
            json!({"availability": "in_stock", "quantity": pieces, "gone_at": null}),
        )
    }

    fn sold(id: &str, gone_at: u64) -> Product {
        record(
            id,
            "Lampa",
            json!({"availability": "sold_out", "quantity": 0, "gone_at": gone_at}),
        )
    }

    fn on(id_: &str, pieces: u32) -> IndexedStock {
        IndexedStock::of(&product(id_, pieces))
    }

    fn gone(id_: &str, at: u64) -> IndexedStock {
        IndexedStock::of(&sold(id_, at))
    }

    fn count(id_: &str, pieces: u32) -> StockLevel {
        StockLevel::new(id(id_), Stock::Available(Some(Quantity::new(pieces))))
    }

    fn names(products: &[Product]) -> Vec<&str> {
        products.iter().map(|p| p.id().as_str()).collect()
    }

    fn strs(ids: &[ProductId]) -> Vec<&str> {
        ids.iter().map(ProductId::as_str).collect()
    }

    fn in_stock(id_: &str, pieces: u32) -> StockPatch {
        StockPatch::in_stock(id(id_), Quantity::new(pieces), now()).unwrap()
    }

    fn sold_out(id_: &str) -> StockPatch {
        StockPatch::sold_out(id(id_), now())
    }

    fn checked(id_: &str) -> StockPatch {
        StockPatch::checked(id(id_), now())
    }

    // The swap guard.

    #[test]
    fn the_swap_is_refused_when_the_source_offered_nothing() {
        assert_eq!(
            swap_guard(0, 5_180, Force::No),
            Verdict::Refuse(Refusal::NothingOffered)
        );
    }

    #[test]
    fn the_swap_is_refused_at_49_percent_of_the_current_offer() {
        assert_eq!(
            swap_guard(49, 100, Force::No),
            Verdict::Refuse(Refusal::TooFewOffered {
                offered: 49,
                on_offer: 100
            })
        );
    }

    #[test]
    fn the_swap_goes_ahead_at_exactly_half_of_the_current_offer() {
        assert_eq!(swap_guard(50, 100, Force::No), Verdict::Proceed);
        assert_eq!(swap_guard(5_180, 5_000, Force::No), Verdict::Proceed);
    }

    #[test]
    fn a_first_sync_has_nothing_to_compare_with_but_still_needs_something() {
        assert_eq!(swap_guard(12, 0, Force::No), Verdict::Proceed);
        assert_eq!(
            swap_guard(0, 0, Force::No),
            Verdict::Refuse(Refusal::NothingOffered)
        );
    }

    #[test]
    fn a_forced_swap_goes_ahead_whatever_the_counts() {
        assert_eq!(swap_guard(0, 5_180, Force::Yes), Verdict::Proceed);
        assert_eq!(swap_guard(49, 100, Force::Yes), Verdict::Proceed);
    }

    // The full-sync merge.

    fn merged(old: &[Product], export: Vec<Product>, listing: &[&str]) -> Merged {
        let listing: Vec<_> = listing.iter().map(|i| count(i, 1)).collect();
        merge(old, export, &listing, now(), keep()).unwrap()
    }

    #[test]
    fn an_id_exported_twice_is_written_once_from_the_later_copy() {
        let out = merged(&[], vec![product("a", 1), product("a", 3)], &["a"]);
        assert_eq!(names(&out.documents), ["a"]);
        assert_eq!(out.documents[0].quantity(), Some(Quantity::new(3)));
        assert_eq!(out.counts.exported_twice, 1);
        assert_eq!(out.counts.on_offer, 1);
    }

    #[test]
    fn the_export_wins_over_a_carried_over_sold_record_of_the_same_id() {
        let out = merged(&[sold("a", NOW - DAY)], vec![product("a", 2)], &["a"]);
        assert_eq!(out.documents, [product("a", 2)]);
        assert_eq!(out.counts.sold_kept, 0);
        assert_eq!(out.counts.on_offer, 1);
    }

    #[test]
    fn an_item_on_offer_in_the_old_index_and_gone_from_the_shop_becomes_sold() {
        let old = record(
            "b",
            "Stolní lampa",
            json!({"availability": "in_stock", "quantity": 2, "gone_at": null}),
        );
        let out = merged(&[old], vec![product("a", 1)], &["a"]);
        assert_eq!(names(&out.documents), ["a", "b"]);
        let b = &out.documents[1];
        assert_eq!(b.availability(), Availability::SoldOut);
        assert_eq!(b.gone_at(), Some(now()));
        assert_eq!(b.quantity(), Some(Quantity::new(0)));
        assert_eq!(b.name(), "Stolní lampa");
        assert_eq!(b.updated_at(), now());
        assert_eq!(out.counts.newly_sold, 1);
        assert_eq!((out.counts.old_on_offer, out.counts.on_offer), (1, 1));
    }

    #[test]
    fn an_exported_id_missing_from_the_listing_is_written_as_sold() {
        let out = merged(
            &[sold("b", NOW - DAY)],
            vec![product("a", 1), product("b", 1)],
            &[],
        );
        assert_eq!(names(&out.documents), ["a", "b"]);
        assert!(out
            .documents
            .iter()
            .all(|p| p.availability() == Availability::SoldOut));
        // Newly gone at `now`; already gone keeps its older moment.
        assert_eq!(out.documents[0].gone_at(), Some(now()));
        assert_eq!(
            out.documents[1].gone_at(),
            Some(UnixSeconds::new(NOW - DAY))
        );
        assert_eq!(out.counts.not_listed, 2);
        assert_eq!(out.counts.on_offer, 0);
        assert!(out.to_fetch.is_empty());
    }

    #[test]
    fn an_on_offer_id_missing_from_the_export_is_fetched_and_keeps_its_old_record_until_then() {
        let old = [product("c", 4)];
        let out = merged(&old, vec![product("a", 1)], &["a", "c", "d"]);
        assert_eq!(strs(&out.to_fetch), ["c", "d"]);
        assert_eq!(out.documents, [product("a", 1), product("c", 4)]);

        // The importer reads them by id and merges once more.
        let out = merged(
            &old,
            vec![product("a", 1), product("c", 3), product("d", 1)],
            &["a", "c", "d"],
        );
        assert!(out.to_fetch.is_empty());
        assert_eq!(
            out.documents,
            [product("a", 1), product("c", 3), product("d", 1)]
        );
    }

    #[test]
    fn a_sold_item_is_carried_over_inside_the_retention_and_dropped_after_it() {
        let old = [
            sold("inside", NOW - 6 * DAY),
            sold("edge", NOW - 7 * DAY),
            sold("outside", NOW - 7 * DAY - 1),
        ];
        let out = merged(&old, vec![product("a", 1)], &["a"]);
        assert_eq!(names(&out.documents), ["a", "edge", "inside"]);
        assert_eq!(out.documents[2], old[0]);
        assert_eq!((out.counts.sold_kept, out.counts.sold_dropped), (2, 1));
    }

    #[test]
    fn a_first_sync_with_no_old_index_writes_the_export() {
        let out = merged(&[], vec![product("b", 2), product("a", 1)], &["a", "b"]);
        assert_eq!(names(&out.documents), ["a", "b"]);
        assert_eq!(out.counts.old_on_offer, 0);
        assert_eq!(out.counts.on_offer, 2);
        assert!(out.to_fetch.is_empty());
        assert_eq!(
            swap_guard(out.counts.on_offer, out.counts.old_on_offer, Force::No),
            Verdict::Proceed
        );
    }

    // The comparison diff.

    fn compared(state: &[IndexedStock], shop: &[StockLevel], force: Force) -> Comparison {
        compare(
            &IndexState::new(state.to_vec()),
            shop,
            &BTreeSet::new(),
            now(),
            keep(),
            force,
        )
    }

    fn applied(comparison: Comparison) -> ComparisonDiff {
        match comparison {
            Comparison::Apply(diff) => diff,
            Comparison::Refused(refusal) => panic!("refused: {refusal:?}"),
        }
    }

    #[test]
    fn a_sale_of_the_last_piece_marks_the_item_sold() {
        let state = [on("a", 1), on("b", 2), on("c", 1)];
        let diff = applied(compared(&state, &[count("b", 2), count("c", 1)], Force::No));
        assert_eq!(diff.sold, [sold_out("a")]);
        assert_eq!(diff.restamps, [checked("b"), checked("c")]);
        assert!(diff.changes.is_empty() && diff.to_fetch.is_empty());
    }

    #[test]
    fn a_new_item_is_fetched_in_full() {
        let diff = applied(compared(
            &[on("a", 1)],
            &[count("a", 1), count("n", 2)],
            Force::No,
        ));
        assert_eq!(strs(&diff.to_fetch), ["n"]);
        assert!(diff.changes.is_empty() && diff.sold.is_empty());
    }

    #[test]
    fn a_changed_quantity_is_written() {
        let diff = applied(compared(&[on("a", 3)], &[count("a", 2)], Force::No));
        assert_eq!(diff.changes, [in_stock("a", 2)]);
        assert!(diff.restamps.is_empty());
    }

    #[test]
    fn a_deactivated_item_with_pieces_left_is_marked_sold() {
        let state = [on("a", 1), on("d", 5)];
        let diff = applied(compared(&state, &[count("a", 1)], Force::No));
        assert_eq!(diff.sold, [sold_out("d")]);
    }

    #[test]
    fn a_sold_item_back_on_offer_is_fetched_not_patched() {
        let state = [on("a", 1), gone("s", NOW - DAY)];
        let diff = applied(compared(&state, &[count("a", 1), count("s", 2)], Force::No));
        assert_eq!(strs(&diff.to_fetch), ["s"]);
        assert!(diff.changes.is_empty() && diff.sold.is_empty());
        assert_eq!(diff.restamps, [checked("a")]);
    }

    #[test]
    fn an_expired_sold_item_is_deleted_and_one_inside_the_retention_is_kept() {
        let state = [
            on("a", 1),
            gone("old", NOW - 8 * DAY),
            gone("recent", NOW - DAY),
        ];
        let diff = applied(compared(&state, &[count("a", 1)], Force::No));
        assert_eq!(strs(&diff.expired), ["old"]);
        assert_eq!(diff.cutoff, UnixSeconds::new(NOW - 7 * DAY));
    }

    #[test]
    fn an_id_the_last_full_sync_skipped_is_not_fetched_again() {
        let skipped: BTreeSet<_> = [id("k"), id("s")].into();
        let state = IndexState::new([on("a", 1), gone("s", NOW - DAY)]);
        let shop = [count("a", 1), count("k", 1), count("s", 1), count("n", 1)];
        let diff = applied(compare(&state, &shop, &skipped, now(), keep(), Force::No));
        assert_eq!(strs(&diff.to_fetch), ["n"]);
    }

    #[test]
    fn an_unchanged_item_is_restamped_and_nothing_else() {
        let diff = applied(compared(&[on("a", 2)], &[count("a", 2)], Force::No));
        assert_eq!(diff.restamps, [checked("a")]);
        assert_eq!(
            serde_json::to_value(&diff.restamps).unwrap(),
            json!([{"id": "a", "stock_checked_at": NOW}])
        );
        assert!(diff.changes.is_empty() && diff.sold.is_empty() && diff.to_fetch.is_empty());
    }

    #[test]
    fn an_empty_shop_answer_changes_nothing() {
        let state = [on("a", 1), on("b", 2), gone("old", NOW - 30 * DAY)];
        assert_eq!(
            compared(&state, &[], Force::No),
            Comparison::Refused(Refusal::TooManySold {
                would_sell: 2,
                on_offer: 2
            })
        );
    }

    #[test]
    fn an_answer_that_would_mark_51_percent_sold_is_refused_and_50_is_not() {
        let ids: Vec<String> = (0..100).map(|i| format!("p{i:03}")).collect();
        let state: Vec<_> = ids.iter().map(|i| on(i, 1)).collect();
        let listed =
            |n: usize| -> Vec<StockLevel> { ids[..n].iter().map(|i| count(i, 1)).collect() };
        assert_eq!(
            compared(&state, &listed(49), Force::No),
            Comparison::Refused(Refusal::TooManySold {
                would_sell: 51,
                on_offer: 100
            })
        );
        assert_eq!(
            applied(compared(&state, &listed(50), Force::No)).sold.len(),
            50
        );
        assert_eq!(
            applied(compared(&state, &listed(49), Force::Yes))
                .sold
                .len(),
            51
        );
    }

    // The quick diff.

    fn answer(products: Vec<Product>, gone: &[&str], stock: StockView) -> Changes {
        Changes {
            products,
            skipped: Vec::new(),
            gone: gone.iter().map(|g| id(g)).collect(),
            stock,
            cursor: SourceCursor::new("next").unwrap(),
        }
    }

    fn quicked(state: &[IndexedStock], changes: Changes) -> QuickWrites {
        quick(&IndexState::new(state.to_vec()), changes, now(), keep())
    }

    #[test]
    fn a_partial_view_naming_a_sold_product_marks_it_sold() {
        let state = [on("a", 1), on("b", 1)];
        let view = StockView::Partial(vec![StockLevel::new(id("a"), Stock::Gone)]);
        let writes = quicked(&state, answer(vec![], &[], view));
        assert_eq!(writes.stock, [sold_out("a")]);
        assert_eq!(writes.view, ViewOutcome::Partial);
    }

    #[test]
    fn a_partial_view_leaves_an_unnamed_product_untouched() {
        let state = [on("a", 1), on("b", 2)];
        let view = StockView::Partial(vec![count("a", 1)]);
        let writes = quicked(&state, answer(vec![], &[], view));
        assert_eq!(writes.stock, [checked("a")]);
    }

    #[test]
    fn a_complete_view_missing_a_product_marks_it_sold() {
        let state = [on("a", 1), on("b", 2), on("c", 3)];
        let view = StockView::Complete(vec![count("a", 1), count("b", 1)]);
        let writes = quicked(&state, answer(vec![], &[], view));
        assert_eq!(
            writes.stock,
            [checked("a"), in_stock("b", 1), sold_out("c")]
        );
        assert_eq!(writes.view, ViewOutcome::Complete);
    }

    #[test]
    fn a_complete_view_marking_more_than_half_sold_is_refused_and_the_products_still_go_in() {
        let state = [on("a", 1), on("b", 1), on("c", 1), on("d", 1)];
        let view = StockView::Complete(vec![count("a", 1)]);
        let writes = quicked(&state, answer(vec![product("n", 2)], &["a"], view));
        assert_eq!(names(&writes.products), ["n"]);
        assert_eq!(writes.gone, [sold_out("a")]);
        assert!(writes.stock.is_empty());
        assert_eq!(
            writes.view,
            ViewOutcome::Refused(Refusal::TooManySold {
                would_sell: 5,
                on_offer: 5
            })
        );
        assert_eq!(writes.cursor.as_str(), "next");
    }

    #[test]
    fn where_a_product_record_and_the_view_disagree_the_view_wins() {
        let state = [on("a", 1)];
        let view = StockView::Partial(vec![count("a", 2)]);
        let writes = quicked(&state, answer(vec![product("a", 3)], &[], view));
        assert_eq!(writes.products, [product("a", 3)]);
        assert_eq!(writes.stock, [in_stock("a", 2)]);
    }

    #[test]
    fn a_view_naming_a_product_the_index_has_as_sold_changes_nothing() {
        let state = [on("a", 1), gone("s", NOW - DAY)];
        for view in [
            StockView::Partial(vec![count("s", 4)]),
            StockView::Complete(vec![count("a", 1), count("s", 4)]),
        ] {
            let writes = quicked(&state, answer(vec![], &[], view));
            assert!(writes.stock.iter().all(|p| p.id().as_str() != "s"));
            assert!(writes.products.is_empty() && writes.gone.is_empty());
        }
    }

    #[test]
    fn a_view_or_a_gone_id_naming_a_product_the_index_does_not_hold_writes_nothing() {
        let state = [on("a", 1)];
        let view = StockView::Partial(vec![count("z", 1), StockLevel::new(id("y"), Stock::Gone)]);
        let writes = quicked(&state, answer(vec![], &["x"], view));
        assert!(
            writes.products.is_empty()
                && writes.gone.is_empty()
                && writes.stock.is_empty()
                && writes.expired.is_empty(),
            "{writes:?}"
        );
    }

    #[test]
    fn a_count_of_none_writes_in_stock_with_no_number() {
        let state = [on("a", 3)];
        let view = StockView::Partial(vec![StockLevel::new(id("a"), Stock::Available(None))]);
        let writes = quicked(&state, answer(vec![], &[], view));
        assert_eq!(writes.stock, [StockPatch::available(id("a"), now())]);
        assert_eq!(
            serde_json::to_value(&writes.stock).unwrap()[0]["quantity"],
            json!(null)
        );
    }

    #[test]
    fn an_edited_product_is_written_whole() {
        let state = [on("a", 1), on("b", 1)];
        let edited = record(
            "a",
            "Lampa, nová cena",
            json!({"availability": "in_stock", "quantity": 1, "gone_at": null}),
        );
        let writes = quicked(
            &state,
            answer(vec![edited.clone()], &[], StockView::Partial(vec![])),
        );
        assert_eq!(writes.products, [edited]);
        assert!(writes.stock.is_empty() && writes.gone.is_empty());
    }

    #[test]
    fn a_newly_active_listing_is_written_and_counts_as_held_for_the_view() {
        let state = [on("a", 1)];
        let view = StockView::Complete(vec![count("a", 1), count("n", 2), count("m", 1)]);
        let writes = quicked(
            &state,
            answer(vec![product("n", 2), product("m", 2)], &[], view),
        );
        assert_eq!(names(&writes.products), ["m", "n"]);
        // `n` was just written as the view has it; `m` sold a piece since.
        assert_eq!(writes.stock, [checked("a"), in_stock("m", 1)]);
        assert_eq!(writes.view, ViewOutcome::Complete);
    }

    #[test]
    fn an_id_reported_gone_is_marked_sold_once() {
        let state = [on("a", 1), on("b", 1), gone("s", NOW - DAY)];
        let writes = quicked(
            &state,
            answer(vec![], &["a", "s"], StockView::Partial(vec![])),
        );
        assert_eq!(writes.gone, [sold_out("a")]);
        assert!(writes.stock.is_empty());
    }

    #[test]
    fn an_expired_sold_item_is_deleted() {
        let state = [
            on("a", 1),
            gone("old", NOW - 8 * DAY),
            gone("recent", NOW - DAY),
        ];
        let writes = quicked(&state, answer(vec![], &[], StockView::Partial(vec![])));
        assert_eq!(strs(&writes.expired), ["old"]);
        assert_eq!(writes.cutoff, UnixSeconds::new(NOW - 7 * DAY));
    }

    #[test]
    fn the_state_reads_from_the_four_fields_and_a_missing_one_is_none() {
        let item: IndexedStock =
            serde_json::from_value(json!({"id": "a", "availability": "in_stock"})).unwrap();
        assert_eq!((item.quantity, item.gone_at), (None, None));
        assert!(item.is_on_offer());
        let state = IndexState::new([item, gone("s", NOW)]);
        assert_eq!((state.len(), state.on_offer()), (2, 1));
    }

    // The complete-view guard counts the gone ids of its answer.

    fn ids(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("p{i:04}")).collect()
    }

    fn gone_and_view(
        on_offer: usize,
        gone_n: usize,
        omitted: usize,
        complete: bool,
    ) -> QuickWrites {
        let all = ids(on_offer);
        let state: Vec<_> = all.iter().map(|i| on(i, 1)).collect();
        let gone_ids: Vec<&str> = all[..gone_n].iter().map(String::as_str).collect();
        let rest = &all[gone_n..];
        let view = if complete {
            StockView::Complete(rest[omitted..].iter().map(|i| count(i, 1)).collect())
        } else {
            StockView::Partial(
                rest[..omitted]
                    .iter()
                    .map(|i| StockLevel::new(id(i), Stock::Gone))
                    .collect(),
            )
        };
        quicked(&state, answer(vec![], &gone_ids, view))
    }

    #[test]
    fn a_complete_view_is_refused_when_its_gone_ids_and_its_omissions_are_over_half() {
        let writes = gone_and_view(1_000, 400, 300, true);
        assert_eq!(
            writes.view,
            ViewOutcome::Refused(Refusal::TooManySold {
                would_sell: 700,
                on_offer: 1_000
            })
        );
        assert_eq!(writes.gone.len(), 400);
        assert!(writes.stock.is_empty());
        assert_eq!(writes.cursor.as_str(), "next");
    }

    #[test]
    fn gone_ids_and_a_complete_view_at_exactly_half_pass_and_one_more_is_refused() {
        let writes = gone_and_view(100, 20, 30, true);
        assert_eq!(writes.view, ViewOutcome::Complete);
        assert_eq!((writes.gone.len(), writes.stock.len()), (20, 80));
        assert_eq!(
            gone_and_view(100, 20, 31, true).view,
            ViewOutcome::Refused(Refusal::TooManySold {
                would_sell: 51,
                on_offer: 100
            })
        );
    }

    #[test]
    fn a_partial_view_is_never_refused_whatever_the_gone_ids() {
        let writes = gone_and_view(1_000, 400, 300, false);
        assert_eq!(writes.view, ViewOutcome::Partial);
        assert_eq!((writes.gone.len(), writes.stock.len()), (400, 300));
    }

    // One id in both the products and the gone ids of one answer.

    #[test]
    fn a_product_also_reported_gone_and_on_offer_is_marked_sold_and_not_written() {
        let state = [on("a", 1), on("b", 1)];
        let writes = quicked(
            &state,
            answer(vec![product("a", 2)], &["a"], StockView::Partial(vec![])),
        );
        assert!(writes.products.is_empty());
        assert_eq!(writes.gone, [sold_out("a")]);
        assert!(writes.stock.is_empty());
    }

    #[test]
    fn a_product_also_reported_gone_and_already_sold_writes_nothing() {
        let state = [on("a", 1), gone("s", NOW - DAY)];
        let writes = quicked(
            &state,
            answer(vec![product("s", 2)], &["s"], StockView::Partial(vec![])),
        );
        // No write at all, so its `gone_at` stays where it was.
        assert!(writes.products.is_empty() && writes.gone.is_empty() && writes.stock.is_empty());
    }

    #[test]
    fn a_product_also_reported_gone_and_not_held_writes_nothing() {
        let state = [on("a", 1)];
        let writes = quicked(
            &state,
            answer(
                vec![product("x", 1)],
                &["x"],
                StockView::Complete(vec![count("a", 1), count("x", 1)]),
            ),
        );
        assert!(writes.products.is_empty() && writes.gone.is_empty());
        assert_eq!(writes.stock, [checked("a")]);
    }

    // Zero days of retention removes at once (D10).

    fn merged_keeping(
        old: &[Product],
        export: Vec<Product>,
        listing: &[&str],
        keep: KeepSold,
    ) -> Merged {
        let listing: Vec<_> = listing.iter().map(|i| count(i, 1)).collect();
        merge(old, export, &listing, now(), keep).unwrap()
    }

    #[test]
    fn a_merge_keeping_zero_days_drops_what_it_marks_sold() {
        // `b` was on offer and is gone from the shop; `c` is exported and not
        // listed.
        let out = merged_keeping(
            &[product("b", 1)],
            vec![product("a", 1), product("c", 1)],
            &["a"],
            KeepSold::days(0),
        );
        assert_eq!(out.documents, [product("a", 1)]);
        assert_eq!((out.counts.newly_sold, out.counts.sold_dropped), (0, 2));
        assert_eq!(out.counts.not_listed, 1);
    }

    #[test]
    fn a_comparison_keeping_zero_days_expires_what_it_marks_sold() {
        let state = IndexState::new([on("a", 1), on("b", 1), on("c", 1), on("d", 1)]);
        let shop = [
            count("a", 1),
            StockLevel::new(id("b"), Stock::Gone),
            count("c", 1),
        ];
        let diff = applied(compare(
            &state,
            &shop,
            &BTreeSet::new(),
            now(),
            KeepSold::days(0),
            Force::No,
        ));
        assert_eq!(diff.sold, [sold_out("b"), sold_out("d")]);
        assert_eq!(strs(&diff.expired), ["b", "d"]);
    }

    #[test]
    fn a_quick_sync_keeping_zero_days_expires_what_it_marks_sold() {
        let state = IndexState::new([on("a", 1), on("b", 1), on("c", 1), on("d", 1)]);
        let view = StockView::Complete(vec![count("b", 1), count("c", 1)]);
        let writes = quick(
            &state,
            answer(vec![], &["a"], view),
            now(),
            KeepSold::days(0),
        );
        assert_eq!(writes.gone, [sold_out("a")]);
        assert_eq!(writes.stock, [checked("b"), checked("c"), sold_out("d")]);
        assert_eq!(strs(&writes.expired), ["a", "d"]);
    }

    #[test]
    fn a_retention_of_one_day_keeps_what_a_decision_marks_sold() {
        let keep = KeepSold::days(1);
        let out = merged_keeping(
            &[product("b", 1)],
            vec![product("a", 1), product("c", 1)],
            &["a"],
            keep,
        );
        assert_eq!(names(&out.documents), ["a", "b", "c"]);
        assert_eq!((out.counts.newly_sold, out.counts.sold_dropped), (2, 0));

        let state = IndexState::new([on("a", 1), on("b", 1)]);
        let diff = applied(compare(
            &state,
            &[count("a", 1)],
            &BTreeSet::new(),
            now(),
            keep,
            Force::No,
        ));
        assert_eq!(diff.sold, [sold_out("b")]);
        assert!(diff.expired.is_empty());

        let writes = quick(
            &state,
            answer(vec![], &["a"], StockView::Partial(vec![])),
            now(),
            keep,
        );
        assert_eq!(writes.gone, [sold_out("a")]);
        assert!(writes.expired.is_empty());
    }

    // A sold old record the listing has and the export lacks.

    #[test]
    fn a_listing_alone_never_puts_a_sold_item_on_offer() {
        let out = merged(&[sold("s", NOW - DAY)], vec![], &["s"]);
        assert_eq!(out.documents, [sold("s", NOW - DAY)]);
        assert_eq!(strs(&out.to_fetch), ["s"]);
        assert_eq!(out.counts.on_offer, 0);
    }

    #[test]
    fn a_listed_sold_record_the_export_lacks_is_counted_and_dropped_past_the_retention() {
        let old = [sold("in", NOW - DAY), sold("out", NOW - 8 * DAY)];
        let out = merged(&old, vec![], &["in", "out"]);
        assert_eq!(out.documents, [sold("in", NOW - DAY)]);
        assert_eq!(strs(&out.to_fetch), ["in", "out"]);
        assert_eq!((out.counts.sold_kept, out.counts.sold_dropped), (1, 1));
    }

    #[test]
    fn an_exported_id_not_listed_whose_old_record_expired_is_dropped() {
        let out = merged(&[sold("x", NOW - 8 * DAY)], vec![product("x", 1)], &[]);
        assert!(out.documents.is_empty(), "{:?}", out.documents);
        assert_eq!((out.counts.not_listed, out.counts.sold_dropped), (1, 1));
        assert_eq!((out.counts.sold_kept, out.counts.newly_sold), (0, 0));
    }

    #[test]
    fn a_refused_complete_view_still_returns_the_expired_items() {
        let state = [on("a", 1), on("b", 1), gone("old", NOW - 8 * DAY)];
        let writes = quicked(&state, answer(vec![], &[], StockView::Complete(vec![])));
        assert!(matches!(writes.view, ViewOutcome::Refused(_)));
        assert_eq!(strs(&writes.expired), ["old"]);
    }
}
