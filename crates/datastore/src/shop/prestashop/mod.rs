//! The first shop platform: PrestaShop, read through its Webservice with a
//! GET-only key.
//!
//! - `map`: from the shop's records (a product, the category listing, the
//!   stock rows) to contract documents. Pure functions, no network.
//! - `text`: the shop's HTML as plain text, and the parameter table inside a
//!   description.
//! - `query`: the requests, which fields each names, and how they are encoded.
//! - `cursor`: the source's own cursor for the quick sync.
//! - `source`: [`PrestaShopSource`], the five questions of a shop source put
//!   to the Webservice.

mod cursor;
mod map;
mod query;
mod source;
mod text;

pub use source::PrestaShopSource;

use crate::contract::{Currency, LABEL_MAX, WARRANTY_MAX_MONTHS};
use crate::error::DatastoreError;
use std::collections::BTreeMap;
use std::time::Duration;

const KEY_ENV_MAX: usize = 100;
const ADDRESS_MAX_BYTES: usize = 500;
const DEFAULT_STOCK_LIST_EVERY: Duration = Duration::from_secs(300);

fn invalid(field: &'static str, reason: impl Into<String>) -> DatastoreError {
    DatastoreError::Invalid {
        field,
        reason: reason.into(),
    }
}

/// An address the source builds on: `http(s)://` and something after it, no
/// query, no fragment, no white space. A trailing `/` is dropped, so that the
/// paths appended to it start with one.
pub(crate) fn check_address(field: &'static str, s: &str) -> Result<String, DatastoreError> {
    let s = s.trim_end_matches('/');
    let rest = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .ok_or_else(|| invalid(field, "does not start with http:// or https://"))?;
    if rest.is_empty() {
        return Err(invalid(field, "has no host"));
    }
    if s.len() > ADDRESS_MAX_BYTES {
        return Err(invalid(
            field,
            format!("is longer than {ADDRESS_MAX_BYTES} bytes"),
        ));
    }
    if s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '?' || c == '#')
    {
        return Err(invalid(
            field,
            "holds a space, a control character, '?' or '#'",
        ));
    }
    Ok(s.to_string())
}

/// A name an environment variable can have: A-Z, 0-9 and '_', not starting
/// with a digit, at most 100. A key is always named by such a variable,
/// never written into a configuration.
pub(crate) fn check_env_name(field: &'static str, name: &str) -> Result<(), DatastoreError> {
    let ok = !name.is_empty()
        && name.len() <= KEY_ENV_MAX
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(invalid(
            field,
            format!(
                "is not an environment variable name (A-Z, 0-9 and '_', not starting with a digit, at most {KEY_ENV_MAX})"
            ),
        ))
    }
}

/// What the shop calls one of its condition values, and the warranty that
/// goes with it when a product's text names none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionGrade {
    name: String,
    warranty_months: Option<u16>,
}

impl ConditionGrade {
    /// `name` is the grade as the shop shows it, e.g. `A - ROZBALENÉ`.
    pub fn new(name: &str, warranty_months: Option<u16>) -> Result<Self, DatastoreError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(invalid("conditions", "a grade name is empty"));
        }
        if name.chars().any(char::is_control) {
            return Err(invalid(
                "conditions",
                "a grade name holds a control character",
            ));
        }
        if name.chars().count() > LABEL_MAX {
            return Err(invalid(
                "conditions",
                format!("a grade name is longer than {LABEL_MAX} characters"),
            ));
        }
        if warranty_months.is_some_and(|m| m > WARRANTY_MAX_MONTHS) {
            return Err(invalid(
                "conditions",
                format!("a warranty is above {WARRANTY_MAX_MONTHS} months"),
            ));
        }
        Ok(Self {
            name: name.to_string(),
            warranty_months,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn warranty_months(&self) -> Option<u16> {
        self.warranty_months
    }
}

/// Whether the source reads the shop's order lines to see a sale within the
/// minute. It needs `order_details` on the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OrderLines {
    #[default]
    Off,
    On,
}

/// How one PrestaShop shop is read. Becomes the `[datastore.source]` section
/// of a company's configuration (DS-5b).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrestaShopSettings {
    url: String,
    key_env: String,
    currency: Currency,
    page_url: String,
    conditions: BTreeMap<String, ConditionGrade>,
    order_lines: OrderLines,
    stock_list_every: Duration,
}

impl PrestaShopSettings {
    /// `url` is where the Webservice answers, without `/api`; `key_env` names
    /// the environment variable that holds the key; `page_url` is the address
    /// the product pages hang from. Order lines are off, the stock listing
    /// runs every 5 minutes, and no condition value has a grade until
    /// [`with_condition`](Self::with_condition) gives it one.
    pub fn new(
        url: &str,
        key_env: &str,
        currency: Currency,
        page_url: &str,
    ) -> Result<Self, DatastoreError> {
        let url = check_address("url", url)?;
        let page_url = check_address("page_url", page_url)?;
        check_env_name("key_env", key_env)?;
        Ok(Self {
            url,
            key_env: key_env.to_string(),
            currency,
            page_url,
            conditions: BTreeMap::new(),
            order_lines: OrderLines::Off,
            stock_list_every: DEFAULT_STOCK_LIST_EVERY,
        })
    }

    /// The grade of the shop's condition value `value` (e.g. `open_box`). A
    /// value given twice keeps the last grade.
    pub fn with_condition(
        mut self,
        value: &str,
        grade: ConditionGrade,
    ) -> Result<Self, DatastoreError> {
        let value = value.trim();
        if value.is_empty() || value.len() > LABEL_MAX || value.chars().any(char::is_control) {
            return Err(invalid(
                "conditions",
                format!("a condition value is empty, longer than {LABEL_MAX} bytes or holds a control character"),
            ));
        }
        self.conditions.insert(value.to_string(), grade);
        Ok(self)
    }

    pub fn with_order_lines(mut self, order_lines: OrderLines) -> Self {
        self.order_lines = order_lines;
        self
    }

    /// How often the quick sync also lists every stock row. At least a second.
    pub fn with_stock_list_every(mut self, every: Duration) -> Result<Self, DatastoreError> {
        if every < Duration::from_secs(1) {
            return Err(invalid("stock_list_every", "is shorter than a second"));
        }
        self.stock_list_every = every;
        Ok(self)
    }

    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn key_env(&self) -> &str {
        &self.key_env
    }

    pub fn currency(&self) -> &Currency {
        &self.currency
    }

    pub fn page_url(&self) -> &str {
        &self.page_url
    }

    /// The grade of a condition value; `None` for a value with no grade set.
    pub fn condition(&self, value: &str) -> Option<&ConditionGrade> {
        self.conditions.get(value)
    }

    pub fn order_lines(&self) -> OrderLines {
        self.order_lines
    }

    pub fn stock_list_every(&self) -> Duration {
        self.stock_list_every
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn czk() -> Currency {
        Currency::parse("CZK").unwrap()
    }

    #[test]
    fn settings_start_with_the_defaults_and_drop_a_trailing_slash() {
        let s = PrestaShopSettings::new(
            "https://www.repasovnik.cz/",
            "NS_PRESTASHOP_KEY",
            czk(),
            "https://www.repasovnik.cz",
        )
        .unwrap();
        assert_eq!(s.url(), "https://www.repasovnik.cz");
        assert_eq!(s.page_url(), "https://www.repasovnik.cz");
        assert_eq!(s.key_env(), "NS_PRESTASHOP_KEY");
        assert_eq!(s.currency().as_str(), "CZK");
        assert_eq!(s.order_lines(), OrderLines::Off);
        assert_eq!(s.stock_list_every(), Duration::from_secs(300));
        assert_eq!(s.condition("open_box"), None);
    }

    #[test]
    fn settings_refuse_an_address_or_a_variable_name_that_cannot_work() {
        let new = |url: &str, key: &str, page: &str| PrestaShopSettings::new(url, key, czk(), page);
        let field = |r: Result<PrestaShopSettings, DatastoreError>| match r {
            Err(DatastoreError::Invalid { field, .. }) => field,
            other => panic!("expected Invalid, got {other:?}"),
        };
        assert_eq!(field(new("www.shop.cz", "K", "https://shop.cz")), "url");
        assert_eq!(field(new("https://", "K", "https://shop.cz")), "url");
        assert_eq!(
            field(new("https://shop.cz/api?x=1", "K", "https://shop.cz")),
            "url"
        );
        assert_eq!(
            field(new("https://shop.cz", "K", "https://shop .cz")),
            "page_url"
        );
        assert_eq!(
            field(new("https://shop.cz", "", "https://shop.cz")),
            "key_env"
        );
        assert_eq!(
            field(new("https://shop.cz", "ns_key", "https://shop.cz")),
            "key_env"
        );
        assert_eq!(
            field(new("https://shop.cz", "1KEY", "https://shop.cz")),
            "key_env"
        );
        assert!(new(
            "http://127.0.0.1:8080",
            "NS_KEY_2",
            "http://127.0.0.1:8080/shop/"
        )
        .is_ok());
    }

    #[test]
    fn a_grade_has_a_name_and_a_warranty_within_the_contract() {
        let g = ConditionGrade::new(" A - ROZBALENÉ ", Some(24)).unwrap();
        assert_eq!(g.name(), "A - ROZBALENÉ");
        assert_eq!(g.warranty_months(), Some(24));
        assert!(ConditionGrade::new("B", None).is_ok());
        assert!(ConditionGrade::new("  ", Some(12)).is_err());
        assert!(ConditionGrade::new("B\u{7}", Some(12)).is_err());
        assert!(ConditionGrade::new(&"Á".repeat(101), Some(12)).is_err());
        assert!(ConditionGrade::new("B", Some(241)).is_err());
        assert!(ConditionGrade::new("B", Some(240)).is_ok());
    }

    #[test]
    fn conditions_order_lines_and_the_listing_interval_can_be_set() {
        let s = PrestaShopSettings::new("https://shop.cz", "K", czk(), "https://shop.cz")
            .unwrap()
            .with_condition("open_box", ConditionGrade::new("A", Some(24)).unwrap())
            .unwrap()
            .with_condition("open_box", ConditionGrade::new("B", Some(12)).unwrap())
            .unwrap()
            .with_order_lines(OrderLines::On)
            .with_stock_list_every(Duration::from_secs(60))
            .unwrap();
        assert_eq!(s.condition("open_box").map(ConditionGrade::name), Some("B"));
        assert_eq!(s.order_lines(), OrderLines::On);
        assert_eq!(s.stock_list_every(), Duration::from_secs(60));
        let base =
            || PrestaShopSettings::new("https://shop.cz", "K", czk(), "https://shop.cz").unwrap();
        assert!(base()
            .with_stock_list_every(Duration::from_millis(999))
            .is_err());
        let grade = || ConditionGrade::new("A", None).unwrap();
        assert!(base().with_condition("", grade()).is_err());
        assert!(base().with_condition("a\nb", grade()).is_err());
    }
}
