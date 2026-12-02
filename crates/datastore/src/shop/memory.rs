//! A shop held in memory, with no platform behind it.
//!
//! It is what the importer's tests run against: if the importer can keep an
//! index fresh from this source, it needs nothing that only one platform has.
//! It is public for the same reason the scripted transport is: the crates
//! that use the datastore test against it too.

use super::{
    Changes, PageToken, ProductPage, ShopSource, SourceCursor, Stock, StockCheck, StockLevel,
    StockView,
};
use crate::contract::{Availability, Product, ProductFields, ProductId, UnixSeconds};
use crate::error::DatastoreError;
use async_trait::async_trait;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;
use std::sync::{Mutex, MutexGuard, PoisonError};

const DEFAULT_PAGE_SIZE: usize = 100;
const TOKEN_PREFIX: &str = "after:";
const CURSOR_PREFIX: &str = "seq:";

/// Whether the source answers one of the two questions a source may decline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Support {
    Yes,
    No,
}

/// What happened to a product, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    /// Listed or edited: the whole record is news.
    Written(ProductId),
    /// Only its count moved.
    Restocked(ProductId),
    /// It left the offer.
    Left(ProductId),
}

impl Event {
    fn id(&self) -> &ProductId {
        match self {
            Event::Written(id) | Event::Restocked(id) | Event::Left(id) => id,
        }
    }
}

struct State {
    on_offer: BTreeMap<ProductId, Product>,
    /// Every change since the source was made, oldest first. A cursor is a
    /// position in it.
    log: Vec<Event>,
}

/// A [`ShopSource`] over products held in memory. A test changes the shop
/// with [`put`](Self::put), [`set_stock`](Self::set_stock) and
/// [`remove`](Self::remove), and the source reports those changes the way a
/// real one would.
pub struct MemorySource {
    state: Mutex<State>,
    page_size: usize,
    changes: Support,
    live_stock: Support,
}

fn not_on_offer(reason: &str) -> DatastoreError {
    DatastoreError::Invalid {
        field: "availability",
        reason: reason.into(),
    }
}

fn check_on_offer(product: &Product) -> Result<(), DatastoreError> {
    if product.availability() == Availability::SoldOut {
        return Err(not_on_offer("a sold_out product is not on offer"));
    }
    Ok(())
}

/// The product as a source hands it over at `now`.
fn stamped(product: &Product, now: UnixSeconds) -> Result<Product, DatastoreError> {
    let mut fields = ProductFields::from(product.clone());
    fields.updated_at = now;
    fields.stock_checked_at = now;
    Product::try_from(fields)
}

fn level(product: &Product) -> StockLevel {
    // An item on offer with a count of zero (on order, say) is still on offer.
    let count = product.quantity().filter(|pieces| pieces.get() > 0);
    StockLevel::new(product.id().clone(), Stock::Available(count))
}

impl MemorySource {
    /// A shop offering `products`. A `sold_out` product is refused: a shop
    /// does not offer what it has sold.
    pub fn new(products: Vec<Product>) -> Result<Self, DatastoreError> {
        let mut on_offer = BTreeMap::new();
        for product in products {
            check_on_offer(&product)?;
            on_offer.insert(product.id().clone(), product);
        }
        Ok(Self {
            state: Mutex::new(State {
                on_offer,
                log: Vec::new(),
            }),
            page_size: DEFAULT_PAGE_SIZE,
            changes: Support::Yes,
            live_stock: Support::Yes,
        })
    }

    /// Pages of `size` products (at least one).
    pub fn with_page_size(mut self, size: usize) -> Self {
        self.page_size = size.max(1);
        self
    }

    /// A source that can only be read whole: `changes` is not supported.
    pub fn without_changes(mut self) -> Self {
        self.changes = Support::No;
        self
    }

    /// A source with no live stock answer: `stock_for` is not supported.
    pub fn without_live_stock(mut self) -> Self {
        self.live_stock = Support::No;
        self
    }

    /// The shop lists a new product or edits one.
    pub fn put(&self, product: Product) -> Result<(), DatastoreError> {
        check_on_offer(&product)?;
        let mut state = self.state();
        state.log.push(Event::Written(product.id().clone()));
        state.on_offer.insert(product.id().clone(), product);
        Ok(())
    }

    /// A product's count moves and nothing else about it does. [`Stock::Gone`]
    /// is a sale of the last piece: the product leaves the offer.
    pub fn set_stock(&self, id: &ProductId, stock: Stock) -> Result<(), DatastoreError> {
        let stock = StockLevel::new(id.clone(), stock).stock();
        let mut state = self.state();
        let Some(product) = state.on_offer.get(id) else {
            return Err(not_on_offer("the product is not on offer"));
        };
        match stock {
            Stock::Gone => {
                state.on_offer.remove(id);
                state.log.push(Event::Left(id.clone()));
            }
            Stock::Available(count) => {
                let mut fields = ProductFields::from(product.clone());
                fields.quantity = count;
                let product = Product::try_from(fields)?;
                state.on_offer.insert(id.clone(), product);
                state.log.push(Event::Restocked(id.clone()));
            }
        }
        Ok(())
    }

    /// A product leaves the offer: sold, switched off or deleted. Nothing
    /// happens for an id that is not on offer.
    pub fn remove(&self, id: &ProductId) {
        let mut state = self.state();
        if state.on_offer.remove(id).is_some() {
            state.log.push(Event::Left(id.clone()));
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[async_trait]
impl StockCheck for MemorySource {
    async fn stock_for(&self, ids: &[ProductId]) -> Result<Vec<StockLevel>, DatastoreError> {
        if self.live_stock == Support::No {
            return Err(DatastoreError::NotSupported { what: "live stock" });
        }
        let state = self.state();
        Ok(ids
            .iter()
            .map(|id| match state.on_offer.get(id) {
                Some(product) => level(product),
                None => StockLevel::new(id.clone(), Stock::Gone),
            })
            .collect())
    }
}

#[async_trait]
impl ShopSource for MemorySource {
    async fn products_page(
        &self,
        after: Option<&PageToken>,
        now: UnixSeconds,
    ) -> Result<ProductPage, DatastoreError> {
        let start = match after {
            None => Bound::Unbounded,
            Some(token) => {
                let id = token
                    .as_str()
                    .strip_prefix(TOKEN_PREFIX)
                    .and_then(|id| ProductId::parse(id).ok())
                    .ok_or(DatastoreError::BadCursor)?;
                Bound::Excluded(id)
            }
        };
        let state = self.state();
        let mut rest = state.on_offer.range((start, Bound::Unbounded));
        let mut products = Vec::new();
        for (_, product) in rest.by_ref().take(self.page_size) {
            products.push(stamped(product, now)?);
        }
        let next = match (products.last(), rest.next()) {
            (Some(last), Some(_)) => Some(PageToken::new(format!(
                "{TOKEN_PREFIX}{}",
                last.id().as_str()
            ))?),
            _ => None,
        };
        Ok(ProductPage {
            products,
            skipped: Vec::new(),
            next,
        })
    }

    async fn products(
        &self,
        ids: &[ProductId],
        now: UnixSeconds,
    ) -> Result<ProductPage, DatastoreError> {
        let state = self.state();
        let mut products = Vec::new();
        for id in ids {
            if let Some(product) = state.on_offer.get(id) {
                products.push(stamped(product, now)?);
            }
        }
        Ok(ProductPage {
            products,
            skipped: Vec::new(),
            next: None,
        })
    }

    async fn on_offer(&self) -> Result<Vec<StockLevel>, DatastoreError> {
        Ok(self.state().on_offer.values().map(level).collect())
    }

    async fn changes(
        &self,
        cursor: Option<&SourceCursor>,
        now: UnixSeconds,
    ) -> Result<Changes, DatastoreError> {
        if self.changes == Support::No {
            return Err(DatastoreError::NotSupported { what: "changes" });
        }
        let state = self.state();
        let next = SourceCursor::new(format!("{CURSOR_PREFIX}{}", state.log.len()))?;
        let Some(cursor) = cursor else {
            return Ok(Changes {
                products: Vec::new(),
                skipped: Vec::new(),
                gone: Vec::new(),
                stock: StockView::Complete(state.on_offer.values().map(level).collect()),
                cursor: next,
            });
        };
        let seen = cursor
            .as_str()
            .strip_prefix(CURSOR_PREFIX)
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n <= state.log.len())
            .ok_or(DatastoreError::BadCursor)?;
        let news = &state.log[seen..];
        let touched: BTreeSet<&ProductId> = news.iter().map(Event::id).collect();
        let written: BTreeSet<&ProductId> = news
            .iter()
            .filter(|event| matches!(event, Event::Written(_)))
            .map(Event::id)
            .collect();
        let mut products = Vec::new();
        let mut gone = Vec::new();
        let mut levels = Vec::new();
        // What a product is now decides how it is reported, whatever happened
        // to it on the way: listed and sold within one interval is "gone".
        for id in touched {
            match state.on_offer.get(id) {
                None => gone.push(id.clone()),
                Some(product) if written.contains(id) => products.push(stamped(product, now)?),
                Some(product) => levels.push(level(product)),
            }
        }
        Ok(Changes {
            products,
            skipped: Vec::new(),
            gone,
            stock: StockView::Partial(levels),
            cursor: next,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::Quantity;
    use std::sync::Arc;

    fn now() -> UnixSeconds {
        UnixSeconds::new(1_795_000_900)
    }

    fn id(s: &str) -> ProductId {
        ProductId::parse(s).unwrap()
    }

    fn product(id: &str, name: &str, pieces: u32) -> Product {
        serde_json::from_value(serde_json::json!({
            "v": 1, "id": id, "reference": null, "name": name, "description": "",
            "price_minor": 10_000, "price_original_minor": null, "currency": "CZK",
            "availability": "in_stock", "quantity": pieces, "gone_at": null,
            "condition": null, "warranty_months": null, "category": ["Zboží"],
            "manufacturer": null, "features": {}, "features_text": "",
            "url": format!("https://shop.example/{id}.html"),
            "updated_at": 1_795_000_000u64, "stock_checked_at": 1_795_000_000u64,
        }))
        .unwrap()
    }

    fn shop() -> MemorySource {
        MemorySource::new(
            ["a", "b", "c", "d", "e"]
                .iter()
                .map(|id| product(id, "Lampa", 1))
                .collect(),
        )
        .unwrap()
    }

    fn ids(page: &ProductPage) -> Vec<&str> {
        page.products.iter().map(|p| p.id().as_str()).collect()
    }

    fn counted(id_: &str, pieces: u32) -> StockLevel {
        StockLevel::new(id(id_), Stock::Available(Some(Quantity::new(pieces))))
    }

    #[tokio::test]
    async fn a_full_export_comes_in_pages_and_says_when_it_ends() {
        let shop = shop().with_page_size(2);
        let first = shop.products_page(None, now()).await.unwrap();
        assert_eq!(ids(&first), ["a", "b"]);
        let second = shop
            .products_page(first.next.as_ref(), now())
            .await
            .unwrap();
        assert_eq!(ids(&second), ["c", "d"]);
        let third = shop
            .products_page(second.next.as_ref(), now())
            .await
            .unwrap();
        assert_eq!(ids(&third), ["e"]);
        assert_eq!(third.next, None);
        assert!(first.skipped.is_empty());
        // What a source hands over carries the caller's clock.
        assert_eq!(first.products[0].updated_at(), now());
        assert_eq!(first.products[0].stock_checked_at(), now());
    }

    #[tokio::test]
    async fn a_last_page_that_is_exactly_full_has_no_next() {
        let shop = MemorySource::new(vec![product("a", "Lampa", 1), product("b", "Lampa", 1)])
            .unwrap()
            .with_page_size(2);
        let page = shop.products_page(None, now()).await.unwrap();
        assert_eq!(ids(&page), ["a", "b"]);
        assert_eq!(page.next, None);
    }

    #[tokio::test]
    async fn a_token_from_elsewhere_is_refused() {
        let token = PageToken::new("500").unwrap();
        assert_eq!(
            shop().products_page(Some(&token), now()).await,
            Err(DatastoreError::BadCursor)
        );
    }

    #[tokio::test]
    async fn products_by_id_leave_out_what_is_not_on_offer() {
        let page = shop()
            .products(&[id("d"), id("zz"), id("a")], now())
            .await
            .unwrap();
        assert_eq!(ids(&page), ["d", "a"]);
        assert_eq!(page.next, None);
        assert_eq!(page.products[0].stock_checked_at(), now());
    }

    #[tokio::test]
    async fn the_offer_is_every_id_with_its_count() {
        let shop =
            MemorySource::new(vec![product("a", "Lampa", 1), product("b", "Lampa", 4)]).unwrap();
        assert_eq!(
            shop.on_offer().await.unwrap(),
            [counted("a", 1), counted("b", 4)]
        );
    }

    #[tokio::test]
    async fn live_stock_answers_every_id_asked_in_the_order_asked() {
        let levels = shop()
            .stock_for(&[id("c"), id("zz"), id("a")])
            .await
            .unwrap();
        assert_eq!(
            levels,
            [
                counted("c", 1),
                StockLevel::new(id("zz"), Stock::Gone),
                counted("a", 1)
            ]
        );
    }

    #[tokio::test]
    async fn a_first_call_gives_a_cursor_and_a_complete_view_and_no_product() {
        let shop =
            MemorySource::new(vec![product("a", "Lampa", 1), product("b", "Lampa", 4)]).unwrap();
        let start = shop.changes(None, now()).await.unwrap();
        assert!(start.products.is_empty());
        assert!(start.gone.is_empty());
        assert_eq!(
            start.stock,
            StockView::Complete(vec![counted("a", 1), counted("b", 4)])
        );
        // Nothing happened since: the next call is empty.
        let quiet = shop.changes(Some(&start.cursor), now()).await.unwrap();
        assert!(quiet.products.is_empty());
        assert!(quiet.gone.is_empty());
        assert_eq!(quiet.stock, StockView::Partial(Vec::new()));
        assert_eq!(quiet.cursor, start.cursor);
    }

    #[tokio::test]
    async fn changes_report_edits_sales_and_counts_each_in_its_own_place() {
        let shop = shop();
        let start = shop.changes(None, now()).await.unwrap().cursor;

        shop.put(product("f", "Nová lampa", 1)).unwrap(); // a new listing
        shop.put(product("a", "Lampa, opravená", 1)).unwrap(); // an edit
        shop.set_stock(&id("b"), Stock::Available(Some(Quantity::new(3))))
            .unwrap(); // a count
        shop.set_stock(&id("c"), Stock::Gone).unwrap(); // the last piece sold
        shop.remove(&id("d")); // taken off by hand
        shop.remove(&id("zz")); // never there: no news

        let later = UnixSeconds::new(1_795_001_000);
        let changes = shop.changes(Some(&start), later).await.unwrap();
        assert_eq!(
            changes
                .products
                .iter()
                .map(|p| (p.id().as_str(), p.name()))
                .collect::<Vec<_>>(),
            [("a", "Lampa, opravená"), ("f", "Nová lampa")]
        );
        assert_eq!(changes.products[0].updated_at(), later);
        assert_eq!(changes.gone, [id("c"), id("d")]);
        assert_eq!(changes.stock, StockView::Partial(vec![counted("b", 3)]));
        assert!(changes.skipped.is_empty());

        // The new cursor is past all of it; the old one still replays it.
        let after = shop.changes(Some(&changes.cursor), later).await.unwrap();
        assert!(after.products.is_empty() && after.gone.is_empty());
        let replay = shop.changes(Some(&start), later).await.unwrap();
        assert_eq!(replay.gone, changes.gone);
    }

    #[tokio::test]
    async fn a_product_listed_and_sold_between_two_calls_is_only_gone() {
        let shop = shop();
        let start = shop.changes(None, now()).await.unwrap().cursor;
        shop.put(product("f", "Nová lampa", 1)).unwrap();
        shop.set_stock(&id("f"), Stock::Gone).unwrap();
        let changes = shop.changes(Some(&start), now()).await.unwrap();
        assert!(changes.products.is_empty());
        assert_eq!(changes.gone, [id("f")]);
        assert_eq!(changes.stock, StockView::Partial(Vec::new()));
    }

    #[tokio::test]
    async fn an_edited_product_whose_count_also_moved_is_written_whole() {
        let shop = shop();
        let start = shop.changes(None, now()).await.unwrap().cursor;
        shop.put(product("a", "Lampa, opravená", 2)).unwrap();
        shop.set_stock(&id("a"), Stock::Available(Some(Quantity::new(1))))
            .unwrap();
        let changes = shop.changes(Some(&start), now()).await.unwrap();
        assert_eq!(changes.products.len(), 1);
        assert_eq!(changes.products[0].quantity(), Some(Quantity::new(1)));
        assert_eq!(changes.stock, StockView::Partial(Vec::new()));
    }

    #[tokio::test]
    async fn a_cursor_from_elsewhere_or_from_the_future_is_refused() {
        let shop = shop();
        for foreign in [r#"{"v":1}"#, "seq:", "seq:x", "seq:1"] {
            let cursor = SourceCursor::new(foreign).unwrap();
            assert_eq!(
                shop.changes(Some(&cursor), now()).await,
                Err(DatastoreError::BadCursor),
                "{foreign}"
            );
        }
    }

    #[tokio::test]
    async fn a_source_can_decline_changes_and_live_stock() {
        let whole = shop().without_changes();
        assert_eq!(
            whole.changes(None, now()).await,
            Err(DatastoreError::NotSupported { what: "changes" })
        );
        assert!(whole.stock_for(&[id("a")]).await.is_ok());
        assert_eq!(whole.on_offer().await.unwrap().len(), 5);

        let no_live = shop().without_live_stock();
        assert_eq!(
            no_live.stock_for(&[id("a")]).await,
            Err(DatastoreError::NotSupported { what: "live stock" })
        );
        assert!(no_live.changes(None, now()).await.is_ok());
    }

    #[tokio::test]
    async fn a_count_set_to_zero_is_a_sale_of_the_last_piece() {
        let shop = shop();
        shop.set_stock(&id("a"), Stock::Available(Some(Quantity::new(0))))
            .unwrap();
        assert_eq!(
            shop.stock_for(&[id("a")]).await.unwrap(),
            [StockLevel::new(id("a"), Stock::Gone)]
        );
        assert_eq!(shop.on_offer().await.unwrap().len(), 4);
        // And a product that is not on offer has no count to move.
        assert!(shop
            .set_stock(&id("a"), Stock::Available(Some(Quantity::new(2))))
            .is_err());
    }

    #[tokio::test]
    async fn a_source_without_counts_says_available_and_no_number() {
        let shop = shop();
        shop.set_stock(&id("a"), Stock::Available(None)).unwrap();
        assert_eq!(
            shop.stock_for(&[id("a")]).await.unwrap(),
            [StockLevel::new(id("a"), Stock::Available(None))]
        );
        let page = shop.products(&[id("a")], now()).await.unwrap();
        assert_eq!(page.products[0].quantity(), None);
        assert_eq!(page.products[0].availability(), Availability::InStock);
    }

    #[test]
    fn a_sold_product_cannot_be_put_on_offer() {
        let sold: Product = {
            let mut json = serde_json::to_value(product("a", "Lampa", 1)).unwrap();
            json["availability"] = "sold_out".into();
            json["quantity"] = 0.into();
            json["gone_at"] = 1_795_000_100u64.into();
            serde_json::from_value(json).unwrap()
        };
        assert!(MemorySource::new(vec![sold.clone()]).is_err());
        assert!(shop().put(sold).is_err());
    }

    /// The chatbot holds a source as a stock check and nothing more.
    #[tokio::test]
    async fn a_source_is_usable_as_a_stock_check_alone() {
        let source: Arc<dyn ShopSource> = Arc::new(shop());
        let check: &dyn StockCheck = source.as_ref();
        assert_eq!(check.stock_for(&[id("a")]).await.unwrap().len(), 1);
    }
}
