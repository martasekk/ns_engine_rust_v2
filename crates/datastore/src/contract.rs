//! The document contract, version 1 (`docs/datastore-contract.md`).
//!
//! A [`Product`] or an [`InfoDoc`] cannot exist without having passed the
//! rules below: both are built only through `TryFrom` of their field structs,
//! and that is also the path `serde` takes when one is read back from the
//! index. So a document a tool receives is a document the importer could have
//! written, and no caller has to check one again.
//!
//! Lengths are counted in characters, not bytes: the text is Czech, and a
//! byte limit would cut names with diacritics shorter than plain ones.

use crate::error::DatastoreError;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use std::collections::BTreeMap;

/// The contract version every document carries in `v`.
pub const CONTRACT_VERSION: u32 = 1;

const ID_MAX_BYTES: usize = 511;
pub(crate) const NAME_MAX: usize = 200;
pub(crate) const DESCRIPTION_MAX: usize = 4_000;
const REFERENCE_MAX: usize = 64;
/// A manufacturer, a condition grade, one category segment or a feature name.
pub(crate) const LABEL_MAX: usize = 100;
const CATEGORY_MAX_DEPTH: usize = 8;
pub(crate) const FEATURES_MAX: usize = 80;
pub(crate) const FEATURE_VALUE_MAX: usize = 200;
const URL_MAX_BYTES: usize = 2_000;
pub(crate) const WARRANTY_MAX_MONTHS: u16 = 240;
const INFO_TEXT_MAX: usize = 8_000;
/// 10^15 minor units. No price is near it, and every integer up to it is
/// exact in the 64-bit floats a JSON reader or a search index may use.
const MONEY_MAX_MINOR: u64 = 1_000_000_000_000_000;

fn invalid(field: &'static str, reason: impl Into<String>) -> DatastoreError {
    DatastoreError::Invalid {
        field,
        reason: reason.into(),
    }
}

/// The rule both id types share: what a search index accepts as a primary key.
fn check_id(field: &'static str, s: &str) -> Result<(), DatastoreError> {
    if s.is_empty() {
        return Err(invalid(field, "is empty"));
    }
    if s.len() > ID_MAX_BYTES {
        return Err(invalid(
            field,
            format!("is longer than {ID_MAX_BYTES} bytes"),
        ));
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(invalid(field, "may hold only A-Z, a-z, 0-9, '_' and '-'"));
    }
    Ok(())
}

/// One line of text: something in it, no control characters, at most `max` characters.
fn check_line(field: &'static str, s: &str, max: usize) -> Result<(), DatastoreError> {
    if s.trim().is_empty() {
        return Err(invalid(field, "is empty"));
    }
    if s.chars().any(char::is_control) {
        return Err(invalid(field, "holds a control character"));
    }
    if s.chars().count() > max {
        return Err(invalid(field, format!("is longer than {max} characters")));
    }
    Ok(())
}

/// Running text: may be empty, may hold line breaks and nothing else below a
/// space, at most `max` characters.
fn check_block(field: &'static str, s: &str, max: usize) -> Result<(), DatastoreError> {
    if s.chars().any(|c| c.is_control() && c != '\n') {
        return Err(invalid(
            field,
            "holds a control character other than a line break",
        ));
    }
    if s.chars().count() > max {
        return Err(invalid(field, format!("is longer than {max} characters")));
    }
    Ok(())
}

fn check_optional_line(
    field: &'static str,
    s: Option<&str>,
    max: usize,
) -> Result<(), DatastoreError> {
    match s {
        Some(s) => check_line(field, s, max),
        None => Ok(()),
    }
}

fn check_url(field: &'static str, s: &str) -> Result<(), DatastoreError> {
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .ok_or_else(|| invalid(field, "does not start with http:// or https://"))?;
    if rest.is_empty() {
        return Err(invalid(field, "has nothing after the scheme"));
    }
    if s.len() > URL_MAX_BYTES {
        return Err(invalid(
            field,
            format!("is longer than {URL_MAX_BYTES} bytes"),
        ));
    }
    if s.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(invalid(field, "holds a space or a control character"));
    }
    Ok(())
}

fn check_version(v: u32) -> Result<(), DatastoreError> {
    if v == CONTRACT_VERSION {
        Ok(())
    } else {
        Err(invalid(
            "v",
            format!("is {v}, and this reader knows version {CONTRACT_VERSION}"),
        ))
    }
}

/// A product's id in its shop, as the index's primary key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProductId(String);

impl ProductId {
    pub fn parse(s: &str) -> Result<Self, DatastoreError> {
        check_id("id", s)?;
        Ok(Self(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ProductId {
    type Error = DatastoreError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        check_id("id", &s)?;
        Ok(Self(s))
    }
}

impl From<ProductId> for String {
    fn from(id: ProductId) -> String {
        id.0
    }
}

/// An info document's id, under the same rule as [`ProductId`] and a
/// different type so that one cannot be passed for the other.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct InfoId(String);

impl InfoId {
    pub fn parse(s: &str) -> Result<Self, DatastoreError> {
        check_id("id", s)?;
        Ok(Self(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for InfoId {
    type Error = DatastoreError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        check_id("id", &s)?;
        Ok(Self(s))
    }
}

impl From<InfoId> for String {
    fn from(id: InfoId) -> String {
        id.0
    }
}

/// An ISO 4217 code: three capital letters. Not checked against the list of
/// currencies in use, which changes; a shop's own code is taken as it is.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Currency(String);

impl Currency {
    pub fn parse(s: &str) -> Result<Self, DatastoreError> {
        if s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase()) {
            Ok(Self(s.to_string()))
        } else {
            Err(invalid("currency", "is not three capital letters"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for Currency {
    type Error = DatastoreError;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        Self::parse(&s)
    }
}

impl From<Currency> for String {
    fn from(c: Currency) -> String {
        c.0
    }
}

/// An amount in minor units (haléře, cents). Never a float.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u64", into = "u64")]
pub struct Money(u64);

impl Money {
    pub fn from_minor(minor: u64) -> Result<Self, DatastoreError> {
        if minor > MONEY_MAX_MINOR {
            return Err(invalid(
                "price_minor",
                format!("is above {MONEY_MAX_MINOR} minor units"),
            ));
        }
        Ok(Self(minor))
    }

    pub fn minor(self) -> u64 {
        self.0
    }
}

impl TryFrom<u64> for Money {
    type Error = DatastoreError;

    fn try_from(minor: u64) -> Result<Self, Self::Error> {
        Self::from_minor(minor)
    }
}

impl From<Money> for u64 {
    fn from(m: Money) -> u64 {
        m.0
    }
}

/// Pieces left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Quantity(u32);

impl Quantity {
    pub fn new(pieces: u32) -> Self {
        Self(pieces)
    }

    pub fn get(self) -> u32 {
        self.0
    }
}

/// A moment, in seconds since 1970 UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UnixSeconds(u64);

impl UnixSeconds {
    pub fn new(seconds: u64) -> Self {
        Self(seconds)
    }

    pub fn get(self) -> u64 {
        self.0
    }
}

/// Whether a product can be had.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    /// On offer and on the shelf.
    InStock,
    /// On offer, delivered after a wait.
    OnOrder,
    /// No longer on offer: sold, switched off or deleted. Kept for a while so
    /// that a question about it can be answered with what happened to it.
    SoldOut,
    /// The source did not say.
    Unknown,
}

/// What an info document is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InfoKind {
    Faq,
    Policy,
    Page,
    Person,
}

/// A product's fields exactly as they are stored. Filled by a shop source and
/// turned into a [`Product`] by `TryFrom`, which is where the rules are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ProductFields {
    pub(crate) v: u32,
    pub(crate) id: ProductId,
    pub(crate) reference: Option<String>,
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) price_minor: Money,
    pub(crate) price_original_minor: Option<Money>,
    pub(crate) currency: Currency,
    pub(crate) availability: Availability,
    pub(crate) quantity: Option<Quantity>,
    pub(crate) gone_at: Option<UnixSeconds>,
    pub(crate) condition: Option<String>,
    pub(crate) warranty_months: Option<u16>,
    pub(crate) category: Vec<String>,
    pub(crate) manufacturer: Option<String>,
    pub(crate) features: BTreeMap<String, String>,
    /// Ignored on the way in and rebuilt from `features`, so that the text an
    /// index searches can never disagree with the parameters it shows.
    #[serde(default)]
    pub(crate) features_text: String,
    pub(crate) url: String,
    pub(crate) updated_at: UnixSeconds,
    pub(crate) stock_checked_at: UnixSeconds,
}

/// One product of one shop, checked against the contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "ProductFields", into = "ProductFields")]
pub struct Product(ProductFields);

impl TryFrom<ProductFields> for Product {
    type Error = DatastoreError;

    fn try_from(mut f: ProductFields) -> Result<Self, Self::Error> {
        check_version(f.v)?;
        check_optional_line("reference", f.reference.as_deref(), REFERENCE_MAX)?;
        check_line("name", &f.name, NAME_MAX)?;
        check_block("description", &f.description, DESCRIPTION_MAX)?;
        if let Some(original) = f.price_original_minor {
            if original <= f.price_minor {
                return Err(invalid(
                    "price_original_minor",
                    "is not above the current price",
                ));
            }
        }
        check_stock(f.availability, f.quantity, f.gone_at)?;
        check_optional_line("condition", f.condition.as_deref(), LABEL_MAX)?;
        if f.warranty_months.is_some_and(|m| m > WARRANTY_MAX_MONTHS) {
            return Err(invalid(
                "warranty_months",
                format!("is above {WARRANTY_MAX_MONTHS}"),
            ));
        }
        if f.category.len() > CATEGORY_MAX_DEPTH {
            return Err(invalid(
                "category",
                format!("is deeper than {CATEGORY_MAX_DEPTH} levels"),
            ));
        }
        for segment in &f.category {
            check_line("category", segment, LABEL_MAX)?;
        }
        check_optional_line("manufacturer", f.manufacturer.as_deref(), LABEL_MAX)?;
        if f.features.len() > FEATURES_MAX {
            return Err(invalid(
                "features",
                format!("has more than {FEATURES_MAX} entries"),
            ));
        }
        for (name, value) in &f.features {
            check_line("features", name, LABEL_MAX)?;
            check_line("features", value, FEATURE_VALUE_MAX)?;
        }
        check_url("url", &f.url)?;
        f.features_text = features_text(&f.features);
        Ok(Self(f))
    }
}

/// The three stock fields have to tell one story.
fn check_stock(
    availability: Availability,
    quantity: Option<Quantity>,
    gone_at: Option<UnixSeconds>,
) -> Result<(), DatastoreError> {
    let gone = availability == Availability::SoldOut;
    if gone != gone_at.is_some() {
        return Err(invalid(
            "gone_at",
            "must be set exactly when availability is sold_out",
        ));
    }
    let pieces = quantity.map(Quantity::get);
    if gone && pieces.is_some_and(|n| n > 0) {
        return Err(invalid("quantity", "is above zero on a sold_out product"));
    }
    if availability == Availability::InStock && pieces == Some(0) {
        return Err(invalid("quantity", "is zero on an in_stock product"));
    }
    Ok(())
}

/// The parameters as one searchable line, in the map's own (sorted) order.
fn features_text(features: &BTreeMap<String, String>) -> String {
    features
        .iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

impl From<Product> for ProductFields {
    fn from(p: Product) -> ProductFields {
        p.0
    }
}

impl Product {
    pub fn id(&self) -> &ProductId {
        &self.0.id
    }

    pub fn reference(&self) -> Option<&str> {
        self.0.reference.as_deref()
    }

    pub fn name(&self) -> &str {
        &self.0.name
    }

    pub fn description(&self) -> &str {
        &self.0.description
    }

    pub fn price(&self) -> Money {
        self.0.price_minor
    }

    pub fn price_original(&self) -> Option<Money> {
        self.0.price_original_minor
    }

    pub fn currency(&self) -> &Currency {
        &self.0.currency
    }

    pub fn availability(&self) -> Availability {
        self.0.availability
    }

    pub fn quantity(&self) -> Option<Quantity> {
        self.0.quantity
    }

    pub fn gone_at(&self) -> Option<UnixSeconds> {
        self.0.gone_at
    }

    pub fn condition(&self) -> Option<&str> {
        self.0.condition.as_deref()
    }

    pub fn warranty_months(&self) -> Option<u16> {
        self.0.warranty_months
    }

    pub fn category(&self) -> &[String] {
        &self.0.category
    }

    pub fn manufacturer(&self) -> Option<&str> {
        self.0.manufacturer.as_deref()
    }

    pub fn features(&self) -> &BTreeMap<String, String> {
        &self.0.features
    }

    pub fn features_text(&self) -> &str {
        &self.0.features_text
    }

    pub fn url(&self) -> &str {
        &self.0.url
    }

    pub fn updated_at(&self) -> UnixSeconds {
        self.0.updated_at
    }

    pub fn stock_checked_at(&self) -> UnixSeconds {
        self.0.stock_checked_at
    }
}

/// A change to a product's stock and nothing else, for an index that updates
/// fields in place. It is built only by its constructors, so a patch cannot
/// leave a stored product in a state [`Product`] would refuse to read.
///
/// A patch is for a product the index already holds. An index that updates
/// in place creates a document for an id it does not know, and that document
/// would hold nothing but these fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StockPatch {
    id: ProductId,
    change: StockChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StockChange {
    /// The three stock fields and both stamps.
    Stock {
        availability: Availability,
        quantity: Option<Quantity>,
        gone_at: Option<UnixSeconds>,
        at: UnixSeconds,
    },
    /// The stock was read and is what the index already says.
    Checked { at: UnixSeconds },
}

impl Serialize for StockPatch {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.change {
            StockChange::Stock {
                availability,
                quantity,
                gone_at,
                at,
            } => {
                let mut map = serializer.serialize_map(Some(6))?;
                map.serialize_entry("id", &self.id)?;
                map.serialize_entry("availability", availability)?;
                map.serialize_entry("quantity", quantity)?;
                map.serialize_entry("gone_at", gone_at)?;
                map.serialize_entry("updated_at", at)?;
                map.serialize_entry("stock_checked_at", at)?;
                map.end()
            }
            StockChange::Checked { at } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("id", &self.id)?;
                map.serialize_entry("stock_checked_at", at)?;
                map.end()
            }
        }
    }
}

impl StockPatch {
    /// The shop has `quantity` pieces, read at `checked_at`. Also what brings
    /// back an item that was marked sold and is on the shelf again.
    pub fn in_stock(
        id: ProductId,
        quantity: Quantity,
        checked_at: UnixSeconds,
    ) -> Result<Self, DatastoreError> {
        if quantity.get() == 0 {
            return Err(invalid("quantity", "is zero on an in_stock product"));
        }
        Ok(Self {
            id,
            change: StockChange::Stock {
                availability: Availability::InStock,
                quantity: Some(quantity),
                gone_at: None,
                at: checked_at,
            },
        })
    }

    /// The shop has the product and gives no count, read at `checked_at`. It
    /// clears a count the index held: a number nobody confirmed is worse
    /// than none.
    pub fn available(id: ProductId, checked_at: UnixSeconds) -> Self {
        Self {
            id,
            change: StockChange::Stock {
                availability: Availability::InStock,
                quantity: None,
                gone_at: None,
                at: checked_at,
            },
        }
    }

    /// The product is no longer on offer, noticed at `at`.
    pub fn sold_out(id: ProductId, at: UnixSeconds) -> Self {
        Self {
            id,
            change: StockChange::Stock {
                availability: Availability::SoldOut,
                quantity: Some(Quantity::new(0)),
                gone_at: Some(at),
                at,
            },
        }
    }

    /// The stock was read at `at` and is what the index already says. Only
    /// `stock_checked_at` moves; `updated_at` stays, because nothing changed.
    pub fn checked(id: ProductId, at: UnixSeconds) -> Self {
        Self {
            id,
            change: StockChange::Checked { at },
        }
    }

    pub fn id(&self) -> &ProductId {
        &self.id
    }
}

/// An info document's fields exactly as they are stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InfoFields {
    pub(crate) v: u32,
    pub(crate) id: InfoId,
    pub(crate) kind: InfoKind,
    pub(crate) title: String,
    pub(crate) text: String,
    pub(crate) url: Option<String>,
    pub(crate) updated_at: UnixSeconds,
}

/// One piece of a company's public information that is not a product: a
/// question and its answer, a policy, a page, a person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "InfoFields", into = "InfoFields")]
pub struct InfoDoc(InfoFields);

impl TryFrom<InfoFields> for InfoDoc {
    type Error = DatastoreError;

    fn try_from(f: InfoFields) -> Result<Self, Self::Error> {
        check_version(f.v)?;
        check_line("title", &f.title, NAME_MAX)?;
        if f.text.trim().is_empty() {
            return Err(invalid("text", "is empty"));
        }
        check_block("text", &f.text, INFO_TEXT_MAX)?;
        if let Some(url) = &f.url {
            check_url("url", url)?;
        }
        Ok(Self(f))
    }
}

impl From<InfoDoc> for InfoFields {
    fn from(d: InfoDoc) -> InfoFields {
        d.0
    }
}

impl InfoDoc {
    pub fn id(&self) -> &InfoId {
        &self.0.id
    }

    pub fn kind(&self) -> InfoKind {
        self.0.kind
    }

    pub fn title(&self) -> &str {
        &self.0.title
    }

    pub fn text(&self) -> &str {
        &self.0.text
    }

    pub fn url(&self) -> Option<&str> {
        self.0.url.as_deref()
    }

    pub fn updated_at(&self) -> UnixSeconds {
        self.0.updated_at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bytes `docs/datastore-contract.md` describes for a product.
    const PRODUCT_JSON: &str = r#"{"v":1,"id":"188229","reference":"A1-8366","name":"Bezdrátová sluchátka Example 1061T, černá","description":"Bezdrátový headset pro hovory.\nS potlačením hluku.","price_minor":440400,"price_original_minor":749000,"currency":"CZK","availability":"in_stock","quantity":1,"gone_at":null,"condition":"Rozbalené","warranty_months":24,"category":["TV, PC a audio","Sluchátka"],"manufacturer":"Example","features":{"S Bluetooth":"ano","Typ sluchátek":"okolo uší"},"features_text":"S Bluetooth: ano; Typ sluchátek: okolo uší","url":"https://shop.example/sluchatka/188229-bezdratova-sluchatka.html","updated_at":1795000000,"stock_checked_at":1795000060}"#;

    const INFO_JSON: &str = r#"{"v":1,"id":"faq-doprava","kind":"faq","title":"Jak dlouho trvá doručení?","text":"Zboží skladem odesíláme do druhého pracovního dne.","url":null,"updated_at":1795000000}"#;

    fn product_fields() -> ProductFields {
        ProductFields {
            v: 1,
            id: ProductId::parse("188229").unwrap(),
            reference: Some("A1-8366".into()),
            name: "Bezdrátová sluchátka Example 1061T, černá".into(),
            description: "Bezdrátový headset pro hovory.\nS potlačením hluku.".into(),
            price_minor: Money::from_minor(440_400).unwrap(),
            price_original_minor: Some(Money::from_minor(749_000).unwrap()),
            currency: Currency::parse("CZK").unwrap(),
            availability: Availability::InStock,
            quantity: Some(Quantity::new(1)),
            gone_at: None,
            condition: Some("Rozbalené".into()),
            warranty_months: Some(24),
            category: vec!["TV, PC a audio".into(), "Sluchátka".into()],
            manufacturer: Some("Example".into()),
            features: BTreeMap::from([
                ("Typ sluchátek".to_string(), "okolo uší".to_string()),
                ("S Bluetooth".to_string(), "ano".to_string()),
            ]),
            features_text: String::new(),
            url: "https://shop.example/sluchatka/188229-bezdratova-sluchatka.html".into(),
            updated_at: UnixSeconds::new(1_795_000_000),
            stock_checked_at: UnixSeconds::new(1_795_000_060),
        }
    }

    fn info_fields() -> InfoFields {
        InfoFields {
            v: 1,
            id: InfoId::parse("faq-doprava").unwrap(),
            kind: InfoKind::Faq,
            title: "Jak dlouho trvá doručení?".into(),
            text: "Zboží skladem odesíláme do druhého pracovního dne.".into(),
            url: None,
            updated_at: UnixSeconds::new(1_795_000_000),
        }
    }

    /// The field a rejected product was rejected for.
    fn rejected(f: ProductFields) -> &'static str {
        match Product::try_from(f) {
            Err(DatastoreError::Invalid { field, .. }) => field,
            Err(_) => "another kind of error",
            Ok(_) => "accepted",
        }
    }

    fn rejected_info(f: InfoFields) -> &'static str {
        match InfoDoc::try_from(f) {
            Err(DatastoreError::Invalid { field, .. }) => field,
            Err(_) => "another kind of error",
            Ok(_) => "accepted",
        }
    }

    #[test]
    fn a_stock_patch_carries_the_stock_fields_and_nothing_else() {
        let id = ProductId::parse("188229").unwrap();
        let sold = StockPatch::sold_out(id.clone(), UnixSeconds::new(1_795_000_100));
        assert_eq!(
            serde_json::to_string(&sold).unwrap(),
            r#"{"id":"188229","availability":"sold_out","quantity":0,"gone_at":1795000100,"updated_at":1795000100,"stock_checked_at":1795000100}"#
        );
        let back =
            StockPatch::in_stock(id, Quantity::new(2), UnixSeconds::new(1_795_000_200)).unwrap();
        assert_eq!(
            serde_json::to_string(&back).unwrap(),
            r#"{"id":"188229","availability":"in_stock","quantity":2,"gone_at":null,"updated_at":1795000200,"stock_checked_at":1795000200}"#
        );
        assert_eq!(back.id().as_str(), "188229");
    }

    #[test]
    fn a_patch_for_a_shop_without_counts_clears_the_count() {
        let id = ProductId::parse("188229").unwrap();
        let patch = StockPatch::available(id, UnixSeconds::new(1_795_000_300));
        assert_eq!(
            serde_json::to_string(&patch).unwrap(),
            r#"{"id":"188229","availability":"in_stock","quantity":null,"gone_at":null,"updated_at":1795000300,"stock_checked_at":1795000300}"#
        );
    }

    #[test]
    fn a_checked_patch_moves_one_stamp_and_nothing_else() {
        let id = ProductId::parse("188229").unwrap();
        let patch = StockPatch::checked(id, UnixSeconds::new(1_795_000_400));
        assert_eq!(
            serde_json::to_string(&patch).unwrap(),
            r#"{"id":"188229","stock_checked_at":1795000400}"#
        );
        assert_eq!(patch.id().as_str(), "188229");
    }

    /// The two new patches laid over a stored product, as an index would lay
    /// them: the result is still a product, and only what the patch names moved.
    #[test]
    fn a_product_patched_as_available_or_checked_still_reads_back() {
        let id = ProductId::parse("188229").unwrap();
        let stored: serde_json::Value = serde_json::from_str(PRODUCT_JSON).unwrap();
        let before: Product = serde_json::from_value(stored.clone()).unwrap();

        let mut checked = stored.clone();
        let patch = StockPatch::checked(id.clone(), UnixSeconds::new(1_795_000_400));
        for (field, value) in serde_json::to_value(patch).unwrap().as_object().unwrap() {
            checked[field] = value.clone();
        }
        let after: Product = serde_json::from_value(checked).unwrap();
        assert_eq!(after.stock_checked_at(), UnixSeconds::new(1_795_000_400));
        assert_eq!(after.updated_at(), before.updated_at());
        assert_eq!(after.quantity(), before.quantity());
        assert_eq!(after.availability(), before.availability());

        let mut available = stored;
        let patch = StockPatch::available(id, UnixSeconds::new(1_795_000_500));
        for (field, value) in serde_json::to_value(patch).unwrap().as_object().unwrap() {
            available[field] = value.clone();
        }
        let after: Product = serde_json::from_value(available).unwrap();
        assert_eq!(after.availability(), Availability::InStock);
        assert_eq!(after.quantity(), None);
        assert_eq!(after.updated_at(), UnixSeconds::new(1_795_000_500));
        assert_eq!(after.name(), before.name());
    }

    #[test]
    fn a_stock_patch_cannot_say_in_stock_with_nothing_on_the_shelf() {
        let id = ProductId::parse("1").unwrap();
        let err = StockPatch::in_stock(id, Quantity::new(0), UnixSeconds::new(1)).unwrap_err();
        assert!(matches!(
            err,
            DatastoreError::Invalid {
                field: "quantity",
                ..
            }
        ));
    }

    /// What an index does with a partial update: the patch's fields replace
    /// the stored ones and the rest stay. Whatever the order of patches, the
    /// result must still be a product the contract accepts.
    #[test]
    fn a_product_patched_in_either_direction_still_reads_back() {
        let id = ProductId::parse("188229").unwrap();
        let mut stored: serde_json::Value = serde_json::from_str(PRODUCT_JSON).unwrap();
        let patches = [
            serde_json::to_value(StockPatch::sold_out(
                id.clone(),
                UnixSeconds::new(1_795_000_100),
            ))
            .unwrap(),
            serde_json::to_value(
                StockPatch::in_stock(id, Quantity::new(1), UnixSeconds::new(1_795_000_200))
                    .unwrap(),
            )
            .unwrap(),
        ];
        let expected = [Availability::SoldOut, Availability::InStock];
        for (patch, availability) in patches.iter().zip(expected) {
            for (field, value) in patch.as_object().unwrap() {
                stored[field] = value.clone();
            }
            let product: Product = serde_json::from_value(stored.clone()).unwrap();
            assert_eq!(product.availability(), availability);
            assert_eq!(product.name(), "Bezdrátová sluchátka Example 1061T, černá");
        }
    }

    fn chars(n: usize) -> String {
        "ř".repeat(n)
    }

    #[test]
    fn a_product_serializes_to_the_contract_bytes_and_reads_back() {
        let product = Product::try_from(product_fields()).unwrap();
        assert_eq!(serde_json::to_string(&product).unwrap(), PRODUCT_JSON);
        let back: Product = serde_json::from_str(PRODUCT_JSON).unwrap();
        assert_eq!(back, product);
    }

    #[test]
    fn an_info_doc_serializes_to_the_contract_bytes_and_reads_back() {
        let doc = InfoDoc::try_from(info_fields()).unwrap();
        assert_eq!(serde_json::to_string(&doc).unwrap(), INFO_JSON);
        let back: InfoDoc = serde_json::from_str(INFO_JSON).unwrap();
        assert_eq!(back, doc);
    }

    #[test]
    fn features_text_is_rebuilt_and_never_trusted() {
        let mut f = product_fields();
        f.features_text = "S Bluetooth: ne".into();
        let product = Product::try_from(f).unwrap();
        assert_eq!(
            product.features_text(),
            "S Bluetooth: ano; Typ sluchátek: okolo uší"
        );
        let stored = PRODUCT_JSON.replace(
            r#""features_text":"S Bluetooth: ano; Typ sluchátek: okolo uší""#,
            r#""features_text":"something else""#,
        );
        let read: Product = serde_json::from_str(&stored).unwrap();
        assert_eq!(read, product);
    }

    #[test]
    fn a_later_optional_field_is_ignored_and_a_missing_one_reads_as_none() {
        let with_extra = PRODUCT_JSON.replacen("{\"v\":1,", "{\"v\":1,\"added_later\":true,", 1);
        let read: Product = serde_json::from_str(&with_extra).unwrap();
        assert_eq!(read, Product::try_from(product_fields()).unwrap());

        let without = PRODUCT_JSON
            .replace(r#""reference":"A1-8366","#, "")
            .replace(
                r#""features_text":"S Bluetooth: ano; Typ sluchátek: okolo uší","#,
                "",
            );
        let read: Product = serde_json::from_str(&without).unwrap();
        assert_eq!(read.reference(), None);
        assert_eq!(
            read.features_text(),
            "S Bluetooth: ano; Typ sluchátek: okolo uší"
        );
    }

    #[test]
    fn a_stored_document_that_breaks_a_rule_does_not_parse_and_names_the_field() {
        let bad = PRODUCT_JSON.replace(r#""gone_at":null"#, r#""gone_at":1795000000"#);
        let err = serde_json::from_str::<Product>(&bad)
            .unwrap_err()
            .to_string();
        assert!(err.contains("gone_at"), "{err}");

        let bad = PRODUCT_JSON.replace(r#""id":"188229""#, r#""id":"18 8229""#);
        let err = serde_json::from_str::<Product>(&bad)
            .unwrap_err()
            .to_string();
        assert!(err.contains("id: may hold only"), "{err}");
    }

    #[test]
    fn ids_hold_only_what_an_index_takes_as_a_key() {
        for ok in ["1", "A1-8366_x", &"a".repeat(511)] {
            assert!(ProductId::parse(ok).is_ok(), "{ok}");
            assert!(InfoId::parse(ok).is_ok(), "{ok}");
        }
        for bad in ["", "a b", "á", "a/b", "a.b", &"a".repeat(512)] {
            assert!(ProductId::parse(bad).is_err(), "{bad}");
            assert!(InfoId::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_currency_is_three_capital_letters() {
        assert_eq!(Currency::parse("CZK").unwrap().as_str(), "CZK");
        for bad in ["czk", "CZ", "CZKK", "C1K", "", "ČZK"] {
            assert!(Currency::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn money_stops_where_a_float_would_stop_being_exact() {
        assert_eq!(
            Money::from_minor(MONEY_MAX_MINOR).unwrap().minor(),
            MONEY_MAX_MINOR
        );
        assert!(Money::from_minor(MONEY_MAX_MINOR + 1).is_err());
        assert!(serde_json::from_str::<Money>("1000000000000001").is_err());
        assert!(serde_json::from_str::<Money>("-1").is_err());
        assert!(serde_json::from_str::<Money>("12.5").is_err());
    }

    #[test]
    fn another_contract_version_is_refused() {
        let mut f = product_fields();
        f.v = 2;
        assert_eq!(rejected(f), "v");
        let mut i = info_fields();
        i.v = 0;
        assert_eq!(rejected_info(i), "v");
    }

    #[test]
    fn a_name_is_one_non_empty_line_counted_in_characters() {
        let mut f = product_fields();
        f.name = chars(200);
        assert!(Product::try_from(f).is_ok());
        for bad in [String::new(), "   ".into(), chars(201), "a\nb".into()] {
            let mut f = product_fields();
            f.name = bad;
            assert_eq!(rejected(f), "name");
        }
    }

    #[test]
    fn a_description_may_be_empty_or_broken_into_lines_and_nothing_stranger() {
        for ok in [String::new(), "a\nb".into(), chars(4_000)] {
            let mut f = product_fields();
            f.description = ok;
            assert!(Product::try_from(f).is_ok());
        }
        for bad in [chars(4_001), "a\tb".into(), "a\u{0}b".into()] {
            let mut f = product_fields();
            f.description = bad;
            assert_eq!(rejected(f), "description");
        }
    }

    #[test]
    fn the_original_price_must_be_above_the_current_one() {
        let mut f = product_fields();
        f.price_original_minor = Some(f.price_minor);
        assert_eq!(rejected(f), "price_original_minor");
        let mut f = product_fields();
        f.price_original_minor = None;
        assert!(Product::try_from(f).is_ok());
    }

    #[test]
    fn gone_at_is_set_exactly_when_the_product_is_sold_out() {
        let when = Some(UnixSeconds::new(1_795_000_100));

        let mut f = product_fields();
        f.gone_at = when;
        assert_eq!(rejected(f), "gone_at");

        let mut f = product_fields();
        f.availability = Availability::SoldOut;
        f.quantity = Some(Quantity::new(0));
        assert_eq!(rejected(f), "gone_at");

        let mut f = product_fields();
        f.availability = Availability::SoldOut;
        f.quantity = Some(Quantity::new(0));
        f.gone_at = when;
        let sold = Product::try_from(f).unwrap();
        assert_eq!(sold.availability(), Availability::SoldOut);
        assert_eq!(sold.gone_at(), when);
    }

    #[test]
    fn the_quantity_agrees_with_the_availability() {
        let mut f = product_fields();
        f.quantity = Some(Quantity::new(0));
        assert_eq!(rejected(f), "quantity");

        let mut f = product_fields();
        f.availability = Availability::SoldOut;
        f.gone_at = Some(UnixSeconds::new(1_795_000_100));
        f.quantity = Some(Quantity::new(1));
        assert_eq!(rejected(f), "quantity");

        // A source that gives no number is still a source.
        for availability in [
            Availability::InStock,
            Availability::OnOrder,
            Availability::Unknown,
        ] {
            let mut f = product_fields();
            f.availability = availability;
            f.quantity = None;
            assert!(Product::try_from(f).is_ok(), "{availability:?}");
        }
        // On order with none on the shelf is what "on order" means.
        let mut f = product_fields();
        f.availability = Availability::OnOrder;
        f.quantity = Some(Quantity::new(0));
        assert!(Product::try_from(f).is_ok());
    }

    #[test]
    fn labels_and_the_category_path_are_bounded() {
        let mut f = product_fields();
        f.category = Vec::new();
        assert!(Product::try_from(f).is_ok());

        let mut f = product_fields();
        f.category = vec!["x".to_string(); 9];
        assert_eq!(rejected(f), "category");

        let mut f = product_fields();
        f.category = vec!["ok".into(), " ".into()];
        assert_eq!(rejected(f), "category");

        let mut f = product_fields();
        f.manufacturer = Some(chars(101));
        assert_eq!(rejected(f), "manufacturer");

        let mut f = product_fields();
        f.condition = Some(String::new());
        assert_eq!(rejected(f), "condition");

        let mut f = product_fields();
        f.reference = Some(chars(65));
        assert_eq!(rejected(f), "reference");

        let mut f = product_fields();
        f.warranty_months = Some(241);
        assert_eq!(rejected(f), "warranty_months");
    }

    #[test]
    fn features_are_bounded_in_number_and_in_length() {
        let mut f = product_fields();
        f.features = (0..80)
            .map(|i| (format!("p{i}"), "v".to_string()))
            .collect();
        assert!(Product::try_from(f).is_ok());

        let mut f = product_fields();
        f.features = (0..81)
            .map(|i| (format!("p{i}"), "v".to_string()))
            .collect();
        assert_eq!(rejected(f), "features");

        for (name, value) in [
            (String::new(), "v".to_string()),
            ("p".to_string(), String::new()),
            (chars(101), "v".to_string()),
            ("p".to_string(), chars(201)),
        ] {
            let mut f = product_fields();
            f.features = BTreeMap::from([(name, value)]);
            assert_eq!(rejected(f), "features");
        }
    }

    #[test]
    fn a_url_is_http_with_something_after_it_and_no_spaces() {
        for ok in ["http://shop.example/a", "https://shop.example"] {
            let mut f = product_fields();
            f.url = ok.into();
            assert!(Product::try_from(f).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "https://",
            "ftp://shop.example/a",
            "shop.example/a",
            "https://shop.example/a b",
            "https://shop.example/a\n",
        ] {
            let mut f = product_fields();
            f.url = bad.into();
            assert_eq!(rejected(f), "url", "{bad}");
        }
        let mut f = product_fields();
        f.url = format!("https://shop.example/{}", "a".repeat(2_000));
        assert_eq!(rejected(f), "url");
    }

    #[test]
    fn an_info_doc_needs_a_title_and_a_text() {
        let mut i = info_fields();
        i.title = " ".into();
        assert_eq!(rejected_info(i), "title");

        let mut i = info_fields();
        i.text = "\n".into();
        assert_eq!(rejected_info(i), "text");

        let mut i = info_fields();
        i.text = chars(8_001);
        assert_eq!(rejected_info(i), "text");

        let mut i = info_fields();
        i.text = chars(8_000);
        assert!(InfoDoc::try_from(i).is_ok());

        let mut i = info_fields();
        i.url = Some("mailto:a@shop.example".into());
        assert_eq!(rejected_info(i), "url");
    }

    #[test]
    fn enums_use_the_contract_spellings() {
        for (availability, spelled) in [
            (Availability::InStock, "\"in_stock\""),
            (Availability::OnOrder, "\"on_order\""),
            (Availability::SoldOut, "\"sold_out\""),
            (Availability::Unknown, "\"unknown\""),
        ] {
            assert_eq!(serde_json::to_string(&availability).unwrap(), spelled);
        }
        for (kind, spelled) in [
            (InfoKind::Faq, "\"faq\""),
            (InfoKind::Policy, "\"policy\""),
            (InfoKind::Page, "\"page\""),
            (InfoKind::Person, "\"person\""),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), spelled);
        }
        assert!(serde_json::from_str::<Availability>("\"sold\"").is_err());
    }
}
