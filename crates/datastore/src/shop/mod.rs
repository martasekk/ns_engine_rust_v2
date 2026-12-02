//! What the importer and the chatbot ask of a shop, whatever runs the shop.
//!
//! Nothing here names a platform. A source answers four questions: everything
//! on offer in full (a page at a time, or by id), the ids on offer with their
//! stock, what changed since a cursor only the source understands, and the
//! stock of some ids right now. A source that cannot answer one of the last
//! two says so with [`DatastoreError::NotSupported`], and its caller leans on
//! what remains.
//!
//! A source lives in this crate: a [`Product`] is built from fields that are
//! not public.

mod memory;
mod prestashop;

pub use memory::MemorySource;
pub(crate) use prestashop::{check_address, check_env_name};
pub use prestashop::{ConditionGrade, OrderLines, PrestaShopSettings, PrestaShopSource};

use crate::contract::{Product, ProductId, Quantity, UnixSeconds};
use crate::error::DatastoreError;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

const PAGE_TOKEN_MAX: usize = 200;
const CURSOR_MAX: usize = 8_000;

/// Whether a product can be had from the shop right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stock {
    /// It can, with this many pieces; `None` when the source gives no count.
    Available(Option<Quantity>),
    /// It cannot: sold, switched off, deleted, or never known to the shop.
    Gone,
}

/// One product's stock as a source read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockLevel {
    id: ProductId,
    stock: Stock,
}

impl StockLevel {
    /// A count of zero is [`Stock::Gone`]: no level says "available, zero pieces".
    pub fn new(id: ProductId, stock: Stock) -> Self {
        let stock = match stock {
            Stock::Available(Some(pieces)) if pieces.get() == 0 => Stock::Gone,
            other => other,
        };
        Self { id, stock }
    }

    pub fn id(&self) -> &ProductId {
        &self.id
    }

    pub fn stock(&self) -> Stock {
        self.stock
    }
}

/// The stock a source read, and how much of the shop it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StockView {
    /// Only the ids named. Nothing follows for any other id.
    Partial(Vec<StockLevel>),
    /// Every id with stock. An id that is not listed is gone.
    Complete(Vec<StockLevel>),
}

fn check_opaque(field: &'static str, s: &str, max: usize) -> Result<(), DatastoreError> {
    let reason = if s.is_empty() {
        "is empty".to_string()
    } else if s.chars().count() > max {
        format!("is longer than {max} characters")
    } else {
        return Ok(());
    };
    Err(DatastoreError::Invalid { field, reason })
}

/// Where the next page of a full export starts. Written and read only by the
/// source that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageToken(String);

impl PageToken {
    pub fn new(token: impl Into<String>) -> Result<Self, DatastoreError> {
        let token = token.into();
        check_opaque("page_token", &token, PAGE_TOKEN_MAX)?;
        Ok(Self(token))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Where a source's account of "what changed" continues. The importer stores
/// it as it came and never looks inside; only the source that made it reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct SourceCursor(String);

impl SourceCursor {
    pub fn new(cursor: impl Into<String>) -> Result<Self, DatastoreError> {
        let cursor = cursor.into();
        check_opaque("cursor", &cursor, CURSOR_MAX)?;
        Ok(Self(cursor))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SourceCursor {
    type Error = DatastoreError;

    fn try_from(cursor: String) -> Result<Self, Self::Error> {
        Self::new(cursor)
    }
}

impl From<SourceCursor> for String {
    fn from(cursor: SourceCursor) -> String {
        cursor.0
    }
}

/// Why a source left a product out of its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SkipReason {
    /// It hangs in no category the source can name a path for.
    NoCategory,
    /// The contract refused it: which field.
    Invalid { field: &'static str },
    /// The shop's record could not be read at all.
    Unreadable,
}

/// A product a source could not turn into a contract document. One bad
/// product never fails a sync; it is counted here instead.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    /// `None` when the record was too broken to say whose it is.
    pub id: Option<ProductId>,
    pub reason: SkipReason,
}

/// Some of what a shop offers, in full.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductPage {
    pub products: Vec<Product>,
    pub skipped: Vec<Skipped>,
    /// `None` on the last page.
    pub next: Option<PageToken>,
}

/// What changed in a shop since a cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    /// New and edited products, to be written whole.
    pub products: Vec<Product>,
    pub skipped: Vec<Skipped>,
    /// Ids that have left the offer.
    pub gone: Vec<ProductId>,
    /// Read after the products, so where the two disagree the view is right.
    pub stock: StockView,
    /// Where the next call continues.
    pub cursor: SourceCursor,
}

/// The one question the chatbot puts to a shop at answer time.
#[async_trait]
pub trait StockCheck: Send + Sync {
    /// One entry per id asked, in the order asked. An id the shop does not
    /// know is [`Stock::Gone`].
    async fn stock_for(&self, ids: &[ProductId]) -> Result<Vec<StockLevel>, DatastoreError>;
}

/// A shop as the importer reads it. `now` is the caller's clock, handed in:
/// it stamps the products a source builds, and no source reads a clock.
#[async_trait]
pub trait ShopSource: StockCheck {
    /// Everything on offer, in full, for the full sync. `None` asks for the
    /// first page, and a `next` of `None` says this was the last. The source
    /// chooses the page size. A product that is not on offer is absent, not
    /// skipped.
    async fn products_page(
        &self,
        after: Option<&PageToken>,
        now: UnixSeconds,
    ) -> Result<ProductPage, DatastoreError>;

    /// Full records by id. An id that is not on offer is absent from the
    /// answer; `next` is `None`.
    async fn products(
        &self,
        ids: &[ProductId],
        now: UnixSeconds,
    ) -> Result<ProductPage, DatastoreError>;

    /// The complete set of ids on offer with their stock, for the comparison.
    /// Every entry is [`Stock::Available`].
    async fn on_offer(&self) -> Result<Vec<StockLevel>, DatastoreError>;

    /// What changed since the cursor, for the quick sync. `None` asks for a
    /// starting cursor: no products, and a complete stock view.
    async fn changes(
        &self,
        cursor: Option<&SourceCursor>,
        now: UnixSeconds,
    ) -> Result<Changes, DatastoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> ProductId {
        ProductId::parse(s).unwrap()
    }

    #[test]
    fn a_count_of_zero_is_gone() {
        let level = StockLevel::new(id("7"), Stock::Available(Some(Quantity::new(0))));
        assert_eq!(level.stock(), Stock::Gone);
        assert_eq!(level.id().as_str(), "7");
    }

    #[test]
    fn a_level_keeps_a_count_and_the_lack_of_one() {
        let counted = StockLevel::new(id("7"), Stock::Available(Some(Quantity::new(3))));
        assert_eq!(counted.stock(), Stock::Available(Some(Quantity::new(3))));
        let uncounted = StockLevel::new(id("7"), Stock::Available(None));
        assert_eq!(uncounted.stock(), Stock::Available(None));
        assert_eq!(StockLevel::new(id("7"), Stock::Gone).stock(), Stock::Gone);
    }

    #[test]
    fn a_page_token_is_at_most_200_characters_and_not_empty() {
        assert!(PageToken::new("").is_err());
        assert_eq!(PageToken::new("500").unwrap().as_str(), "500");
        // Characters, not bytes: 200 two-byte letters pass.
        assert!(PageToken::new("ř".repeat(200)).is_ok());
        assert!(matches!(
            PageToken::new("ř".repeat(201)),
            Err(DatastoreError::Invalid {
                field: "page_token",
                ..
            })
        ));
    }

    #[test]
    fn a_cursor_is_at_most_8000_characters_and_not_empty() {
        assert!(SourceCursor::new("").is_err());
        assert!(SourceCursor::new("x".repeat(8_000)).is_ok());
        assert!(matches!(
            SourceCursor::new("x".repeat(8_001)),
            Err(DatastoreError::Invalid {
                field: "cursor",
                ..
            })
        ));
    }

    #[test]
    fn a_cursor_is_stored_as_a_plain_string_and_checked_when_read_back() {
        let cursor = SourceCursor::new(r#"{"v":1,"mark":"2026-11-26 11:27:09"}"#).unwrap();
        let stored = serde_json::to_value(&cursor).unwrap();
        assert_eq!(
            stored,
            serde_json::json!(r#"{"v":1,"mark":"2026-11-26 11:27:09"}"#)
        );
        assert_eq!(
            serde_json::from_value::<SourceCursor>(stored).unwrap(),
            cursor
        );
        assert!(serde_json::from_value::<SourceCursor>(serde_json::json!("")).is_err());
        assert!(
            serde_json::from_value::<SourceCursor>(serde_json::json!("x".repeat(8_001))).is_err()
        );
    }
}
