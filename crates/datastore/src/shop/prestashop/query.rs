//! The Webservice requests this source sends: which fields each names, and
//! how a request's values are written into its path.
//!
//! Every request names its fields in `display` (never `full`, which would
//! also bring the purchase price), asks for JSON, and has every key and value
//! percent-encoded, so that a filter such as `>[2026-11-26 11:27:09]` cannot
//! break the path. The key never appears here: it travels in the header.

use std::fmt::Write as _;

/// A product's full record: what the mapping reads, plus `date_upd` for the
/// cursor. Not `quantity`, which is never used (the stock row is).
pub(crate) const PRODUCT_FIELDS: &[&str] = &[
    "id",
    "active",
    "reference",
    "name",
    "description",
    "description_short",
    "condition",
    "manufacturer_name",
    "id_category_default",
    "link_rewrite",
    "ean13",
    "final_price",
    "price_without_reduction",
    "date_upd",
];
/// Every stock request names all three: the mapping refuses a row without
/// its combination.
pub(crate) const STOCK_FIELDS: &[&str] = &["id_product", "id_product_attribute", "quantity"];
pub(crate) const CATEGORY_FIELDS: &[&str] =
    &["id", "id_parent", "level_depth", "name", "link_rewrite"];
/// The light listing of the quick sync.
pub(crate) const LIGHT_FIELDS: &[&str] = &["id", "date_upd", "active"];
/// Three of an order line's 48 fields: a line is only a pointer to products.
pub(crate) const LINE_FIELDS: &[&str] = &["id", "product_id", "product_quantity"];
pub(crate) const ACTIVE_FIELDS: &[&str] = &["id", "active"];

/// One request to the shop's Webservice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Query {
    resource: &'static str,
    params: Vec<(String, String)>,
}

/// Everything but the unreserved characters of RFC 3986 is percent-encoded.
fn encode(s: &str, out: &mut String) {
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "%{b:02X}");
        }
    }
}

/// `[a|b|c]`: the shop's way of asking for any of several values.
pub(crate) fn any_of(ids: &[u64]) -> String {
    let joined: Vec<String> = ids.iter().map(u64::to_string).collect();
    format!("[{}]", joined.join("|"))
}

impl Query {
    pub(crate) fn new(resource: &'static str, display: &[&str]) -> Self {
        Self {
            resource,
            params: vec![("display".into(), format!("[{}]", display.join(",")))],
        }
    }

    /// The full record of a product, with both price fields as the shop's
    /// pages show them: with tax, the current one reduced, the original one
    /// not. The shop leaves both out unless they are named.
    pub(crate) fn products() -> Self {
        Self::new("products", PRODUCT_FIELDS)
            .param("price[final_price][use_tax]", "1")
            .param("price[final_price][use_reduction]", "1")
            .param("price[price_without_reduction][use_tax]", "1")
            .param("price[price_without_reduction][use_reduction]", "0")
    }

    pub(crate) fn param(mut self, key: &str, value: impl Into<String>) -> Self {
        self.params.push((key.to_string(), value.into()));
        self
    }

    pub(crate) fn filter(self, field: &str, value: impl Into<String>) -> Self {
        self.param(&format!("filter[{field}]"), value)
    }

    /// The path the transport appends to the shop's address.
    pub(crate) fn path(&self) -> String {
        let mut out = format!("/api/{}?", self.resource);
        for (key, value) in &self.params {
            encode(key, &mut out);
            out.push('=');
            encode(value, &mut out);
            out.push('&');
        }
        out.push_str("output_format=JSON");
        out
    }

    pub(crate) fn resource(&self) -> &'static str {
        self.resource
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_and_value_is_encoded_and_json_is_asked_for() {
        let q = Query::new("products", LIGHT_FIELDS)
            .filter("date_upd", ">[2026-11-26 11:27:09]")
            .param("date", "1");
        assert_eq!(
            q.path(),
            "/api/products?display=%5Bid%2Cdate_upd%2Cactive%5D\
             &filter%5Bdate_upd%5D=%3E%5B2026-11-26%2011%3A27%3A09%5D&date=1&output_format=JSON"
        );
        assert_eq!(q.resource(), "products");
    }

    #[test]
    fn any_of_joins_ids_the_shops_way() {
        assert_eq!(any_of(&[7, 12, 188525]), "[7|12|188525]");
        assert_eq!(
            Query::new("stock_availables", STOCK_FIELDS)
                .filter("id_product", any_of(&[1, 2]))
                .path(),
            "/api/stock_availables?display=%5Bid_product%2Cid_product_attribute%2Cquantity%5D\
             &filter%5Bid_product%5D=%5B1%7C2%5D&output_format=JSON"
        );
    }

    #[test]
    fn a_full_record_names_its_fields_and_both_prices() {
        let path = Query::products().path();
        assert!(path.starts_with("/api/products?display=%5Bid%2Cactive%2Creference%2Cname%2C"));
        assert!(path.contains("final_price%2Cprice_without_reduction%2Cdate_upd%5D"));
        assert!(path.contains("&price%5Bfinal_price%5D%5Buse_tax%5D=1"));
        assert!(path.contains("&price%5Bfinal_price%5D%5Buse_reduction%5D=1"));
        assert!(path.contains("&price%5Bprice_without_reduction%5D%5Buse_tax%5D=1"));
        assert!(path.contains("&price%5Bprice_without_reduction%5D%5Buse_reduction%5D=0"));
        assert!(!path.contains("full"));
        assert!(!path.contains("quantity"));
        assert!(!path.contains("wholesale"));
    }

    #[test]
    fn letters_outside_ascii_are_encoded_as_utf8() {
        assert_eq!(
            Query::new("x", &["a"]).param("q", "č ř").path(),
            "/api/x?display=%5Ba%5D&q=%C4%8D%20%C5%99&output_format=JSON"
        );
    }
}
