//! From PrestaShop's records to contract documents, with no network.
//!
//! Section 4 of the plan ("How repasovnik.cz fills the contract") is the
//! specification. The shop's JSON mixes numbers and strings for the same kind
//! of value (ids are numbers, flags and prices are strings, and the stock
//! rows were never seen raw), so every id, flag and count is read from
//! either.
//!
//! One product's record decides only that product: a record the mapping
//! cannot use is a [`Skipped`] with its reason, never an error of the call.
//! A listing that is not of the expected shape at all is an error, because
//! nothing in it can be trusted.

use super::text::{self, cap};
use super::PrestaShopSettings;
use crate::contract::{
    Availability, Money, Product, ProductFields, ProductId, Quantity, UnixSeconds,
    CONTRACT_VERSION, DESCRIPTION_MAX, LABEL_MAX, NAME_MAX,
};
use crate::error::DatastoreError;
use crate::shop::{SkipReason, Skipped};
use serde_json::{Map, Value};
use std::collections::HashMap;

/// The shop's root and its "all products" level are depths 0 and 1; a path
/// names the levels from 2 down.
const FIRST_NAMED_DEPTH: i64 = 2;
/// More steps up than any category tree has: past this the tree has a cycle.
const CATEGORY_WALK_MAX: usize = 16;
/// Whole units of a price: more digits than this cannot be a price.
const PRICE_DIGITS_MAX: usize = 15;
const MINOR_PER_UNIT: u64 = 100;

pub(crate) fn int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// An id the shop gave: a whole number above zero.
pub(crate) fn shop_id(v: Option<&Value>) -> Option<u64> {
    int(v)
        .and_then(|n| u64::try_from(n).ok())
        .filter(|&n| n > 0)
}

pub(crate) fn flag(v: Option<&Value>) -> Option<bool> {
    match v? {
        Value::Bool(b) => Some(*b),
        other => match int(Some(other))? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
    }
}

/// A text field the record may leave out: absent or null is `Ok(None)`,
/// anything but a string is `Err`.
fn optional_text<'a>(r: &'a Map<String, Value>, field: &str) -> Result<Option<&'a str>, ()> {
    match r.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(()),
    }
}

/// The rows of a listing, `{"<resource>": [...]}`. The shop answers `[]`
/// when there are none.
pub(crate) fn listing<'a>(answer: &'a Value, resource: &str) -> Option<&'a [Value]> {
    match answer {
        Value::Array(rows) if rows.is_empty() => Some(&[]),
        Value::Object(o) => o.get(resource)?.as_array().map(Vec::as_slice),
        _ => None,
    }
}

pub(crate) fn wrong_shape(what: &str) -> DatastoreError {
    DatastoreError::ShopUnavailable {
        reason: format!("the shop's {what} is not of the expected shape"),
    }
}

/// A price as the shop writes it ("308.500000"), in whole units rounded half
/// up, which is what the shop's pages show (checked on four half-crown
/// prices on 2026-11-26). Read digit by digit, never through a float.
///
/// shortcut: whole units only, which suits a shop that shows whole crowns;
/// a shop that shows cents needs the number of decimals as a setting.
fn whole_units(v: Option<&Value>) -> Option<u64> {
    let written = match v? {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    let (units, fraction) = written.split_once('.').unwrap_or((&written, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if units.is_empty() || units.len() > PRICE_DIGITS_MAX || !digits(units) || !digits(fraction) {
        return None;
    }
    let units: u64 = units.parse().ok()?;
    let up = fraction.bytes().next().is_some_and(|b| b >= b'5');
    Some(units + u64::from(up))
}

fn money(units: u64) -> Result<Money, DatastoreError> {
    let minor = units
        .checked_mul(MINOR_PER_UNIT)
        .ok_or_else(|| DatastoreError::Invalid {
            field: "price_minor",
            reason: "does not fit".into(),
        })?;
    Money::from_minor(minor)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Category {
    parent: u64,
    depth: i64,
    /// As text, capped to the contract's label length.
    name: String,
    link_rewrite: String,
}

/// Where a product's page hangs and the category path it shows.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place<'a> {
    link_rewrite: &'a str,
    /// Outermost first.
    path: Vec<String>,
}

/// The shop's category tree, read once from the category listing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Categories(HashMap<u64, Category>);

impl Categories {
    /// From the listing's answer. A category whose entry cannot be read is
    /// left out, which costs only the products filed under it.
    pub(crate) fn from_answer(answer: &Value) -> Result<Self, DatastoreError> {
        let rows = listing(answer, "categories").ok_or_else(|| wrong_shape("category listing"))?;
        let mut by_id = HashMap::with_capacity(rows.len());
        for row in rows {
            let Some(r) = row.as_object() else { continue };
            let (Some(id), Some(parent), Some(depth), Some(Value::String(name))) = (
                shop_id(r.get("id")),
                int(r.get("id_parent")).and_then(|n| u64::try_from(n).ok()),
                int(r.get("level_depth")),
                r.get("name"),
            ) else {
                continue;
            };
            let link_rewrite = match r.get("link_rewrite") {
                Some(Value::String(s)) => s.trim().to_string(),
                _ => String::new(),
            };
            by_id.entry(id).or_insert(Category {
                parent,
                depth,
                name: cap(text::plain(name), LABEL_MAX),
                link_rewrite,
            });
        }
        Ok(Self(by_id))
    }

    /// The place of a product whose default category is `id`. `None` when
    /// the category is unknown, has no address, or its path does not reach
    /// the root.
    fn place(&self, id: u64) -> Option<Place<'_>> {
        let first = self.0.get(&id)?;
        if first.link_rewrite.is_empty() {
            return None;
        }
        let mut path = Vec::new();
        let mut current = first;
        for _ in 0..CATEGORY_WALK_MAX {
            if current.depth < FIRST_NAMED_DEPTH {
                path.reverse();
                return Some(Place {
                    link_rewrite: &first.link_rewrite,
                    path,
                });
            }
            path.push(current.name.clone());
            current = self.0.get(&current.parent)?;
        }
        None
    }
}

/// Pieces per product, from the shop's stock rows: never the product's own
/// `quantity` field, which is an older copy (section 2 of the plan).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct StockRows(HashMap<u64, u32>);

impl StockRows {
    /// From a stock listing's answer. Every row must carry `id_product`,
    /// `id_product_attribute` and `quantity`: a row that cannot be read could
    /// be the one that says an item is still there. A row for a combination
    /// (`id_product_attribute` not 0) is ignored, and so is a second row for
    /// the same product; a count below zero reads as zero.
    pub(crate) fn from_answer(answer: &Value) -> Result<Self, DatastoreError> {
        let rows =
            listing(answer, "stock_availables").ok_or_else(|| wrong_shape("stock listing"))?;
        let mut pieces = HashMap::with_capacity(rows.len());
        for row in rows {
            let r = row.as_object().ok_or_else(|| wrong_shape("stock row"))?;
            let (Some(product), Some(attribute), Some(quantity)) = (
                shop_id(r.get("id_product")),
                int(r.get("id_product_attribute")),
                int(r.get("quantity")),
            ) else {
                return Err(wrong_shape("stock row"));
            };
            if attribute != 0 {
                continue;
            }
            let count = u32::try_from(quantity.max(0)).unwrap_or(u32::MAX);
            pieces.entry(product).or_insert(count);
        }
        Ok(Self(pieces))
    }

    /// `None` when the product has no row of its own.
    pub(crate) fn pieces(&self, product: u64) -> Option<u32> {
        self.0.get(&product).copied()
    }

    /// Adds the rows of another answer, keeping a product's first row.
    pub(crate) fn absorb(&mut self, other: StockRows) {
        for (product, count) in other.0 {
            self.0.entry(product).or_insert(count);
        }
    }

    /// Every product with a row above zero, ascending by id.
    pub(crate) fn above_zero(&self) -> Vec<(u64, u32)> {
        let mut rows: Vec<(u64, u32)> = self
            .0
            .iter()
            .filter(|(_, n)| **n > 0)
            .map(|(p, n)| (*p, *n))
            .collect();
        rows.sort_unstable();
        rows
    }
}

/// One product record of the shop as a contract document. `Ok(None)` when it
/// is not on offer: inactive, or without a stock row above zero. A record
/// that is on offer and cannot be mapped is `Err` with the reason.
pub(crate) fn map_product(
    record: &Value,
    settings: &PrestaShopSettings,
    categories: &Categories,
    stock: &StockRows,
    now: UnixSeconds,
) -> Result<Option<Product>, Skipped> {
    let unreadable_record = Skipped {
        id: None,
        reason: SkipReason::Unreadable,
    };
    let Some(r) = record.as_object() else {
        return Err(unreadable_record);
    };
    let Some(number) = shop_id(r.get("id")) else {
        return Err(unreadable_record);
    };
    let Ok(id) = ProductId::parse(&number.to_string()) else {
        return Err(unreadable_record);
    };
    let skip = |reason: SkipReason| Skipped {
        id: Some(id.clone()),
        reason,
    };
    let unreadable = || skip(SkipReason::Unreadable);

    let active = flag(r.get("active")).ok_or_else(unreadable)?;
    let pieces = stock.pieces(number).unwrap_or(0);
    if !active || pieces == 0 {
        return Ok(None);
    }

    let place = shop_id(r.get("id_category_default"))
        .and_then(|c| categories.place(c))
        .ok_or_else(|| skip(SkipReason::NoCategory))?;
    let name = match r.get("name") {
        Some(Value::String(s)) => cap(text::plain(s), NAME_MAX),
        _ => return Err(unreadable()),
    };
    let link_rewrite = match r.get("link_rewrite") {
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim(),
        _ => return Err(unreadable()),
    };
    let price = whole_units(r.get("final_price")).ok_or_else(unreadable)?;
    let original = match r.get("price_without_reduction") {
        None | Some(Value::Null) => None,
        // Compared after rounding: two prices that round to the same crown
        // show no reduction.
        v => Some(whole_units(v).ok_or_else(unreadable)?).filter(|&o| o > price),
    };
    let html = optional_text(r, "description")
        .map_err(|()| unreadable())?
        .unwrap_or("");
    let short = optional_text(r, "description_short")
        .map_err(|()| unreadable())?
        .unwrap_or("");
    let reference = optional_text(r, "reference")
        .map_err(|()| unreadable())?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let ean = optional_text(r, "ean13")
        .map_err(|()| unreadable())?
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let grade = optional_text(r, "condition")
        .map_err(|()| unreadable())?
        .and_then(|value| settings.condition(value.trim()));
    // A string, `false` or an object in this shop: only a string names a brand.
    let manufacturer = match r.get("manufacturer_name") {
        Some(Value::String(s)) => Some(cap(text::plain(s), LABEL_MAX)).filter(|s| !s.is_empty()),
        _ => None,
    };

    let description = text::description(html);
    let warranty_months = text::warranty_months(&text::plain(short))
        .or_else(|| text::warranty_months(&text::plain(html)))
        .or_else(|| grade.and_then(|g| g.warranty_months()));
    let url = match ean {
        Some(ean) => format!(
            "{}/{}/{number}-{link_rewrite}-{ean}.html",
            settings.page_url(),
            place.link_rewrite
        ),
        None => format!(
            "{}/{}/{number}-{link_rewrite}.html",
            settings.page_url(),
            place.link_rewrite
        ),
    };
    let refused = |e: DatastoreError| match e {
        DatastoreError::Invalid { field, .. } => skip(SkipReason::Invalid { field }),
        _ => unreadable(),
    };

    let fields = ProductFields {
        v: CONTRACT_VERSION,
        id: id.clone(),
        reference: reference.map(str::to_string),
        name,
        description: cap(description.text, DESCRIPTION_MAX),
        price_minor: money(price).map_err(refused)?,
        price_original_minor: original.map(money).transpose().map_err(refused)?,
        currency: settings.currency().clone(),
        availability: Availability::InStock,
        quantity: Some(Quantity::new(pieces)),
        gone_at: None,
        condition: grade.map(|g| g.name().to_string()),
        warranty_months,
        category: place.path,
        manufacturer,
        features: description.features,
        features_text: String::new(),
        url,
        updated_at: now,
        stock_checked_at: now,
    };
    Product::try_from(fields).map(Some).map_err(refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::Currency;
    use crate::shop::prestashop::ConditionGrade;
    use serde_json::json;

    /// Nine products cut from DS-1's export with only the fields the source
    /// asks for, and the categories above them.
    const PRODUCTS: &str = include_str!("../../../tests/fixtures/prestashop/products.json");
    const CATEGORIES: &str = include_str!("../../../tests/fixtures/prestashop/categories.json");
    const SHOP: &str = "https://www.repasovnik.cz";

    fn now() -> UnixSeconds {
        UnixSeconds::new(1_795_700_000)
    }

    fn record(id: u64) -> Value {
        let all: Value = serde_json::from_str(PRODUCTS).unwrap();
        all["products"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == json!(id))
            .cloned()
            .unwrap()
    }

    fn grade(name: &str, months: u16) -> ConditionGrade {
        ConditionGrade::new(name, Some(months)).unwrap()
    }

    /// The shop's grades, as far as the export names them. `new_damaged_box`
    /// is left without one on purpose.
    fn settings() -> PrestaShopSettings {
        PrestaShopSettings::new(
            SHOP,
            "NS_PRESTASHOP_KEY",
            Currency::parse("CZK").unwrap(),
            SHOP,
        )
        .unwrap()
        .with_condition("new", grade("A - NOVÉ", 24))
        .unwrap()
        .with_condition("open_box", grade("A - ROZBALENÉ", 24))
        .unwrap()
        .with_condition(
            "showroom_product",
            grade("B - PŘEDVÁDĚCÍ Z VÝSTAV A VELETRHŮ", 12),
        )
        .unwrap()
    }

    fn categories() -> Categories {
        Categories::from_answer(&serde_json::from_str(CATEGORIES).unwrap()).unwrap()
    }

    /// Stock rows as `(product, combination, quantity)`, the numbers written
    /// as strings the way the shop writes most values.
    fn rows(rows: &[(u64, u64, i64)]) -> StockRows {
        let rows: Vec<Value> = rows
            .iter()
            .map(|(p, a, q)| {
                json!({"id": p * 10, "id_product": p.to_string(),
                       "id_product_attribute": a.to_string(), "quantity": q.to_string()})
            })
            .collect();
        StockRows::from_answer(&json!({ "stock_availables": rows })).unwrap()
    }

    fn map_with(record: &Value, stock: &StockRows) -> Result<Option<Product>, Skipped> {
        map_product(record, &settings(), &categories(), stock, now())
    }

    /// A fixture product with a stock row of `pieces`.
    fn mapped(id: u64, pieces: i64) -> Product {
        mapped_from(&record(id), id, pieces)
    }

    fn mapped_from(r: &Value, id: u64, pieces: i64) -> Product {
        map_with(r, &rows(&[(id, 0, pieces)])).unwrap().unwrap()
    }

    fn skipped(record: &Value, id: u64) -> SkipReason {
        let skip = map_with(record, &rows(&[(id, 0, 1)])).unwrap_err();
        assert_eq!(
            skip.id.as_ref().map(ProductId::as_str),
            Some(id.to_string().as_str())
        );
        skip.reason
    }

    #[test]
    fn a_price_is_rounded_half_up_to_whole_crowns() {
        // 308.500000 is shown as 309 Kč on the product's page.
        let p = mapped(187401, 3);
        assert_eq!(p.price().minor(), 30_900);
        assert_eq!(p.price_original().map(Money::minor), Some(49_000));
        assert_eq!(p.currency().as_str(), "CZK");
        // 0.500000 is one crown.
        assert_eq!(mapped(21307, 1).price().minor(), 100);
        // 18599.000000, and 5389.080000 down to 5389.
        assert_eq!(mapped(188525, 1).price().minor(), 1_859_900);
        assert_eq!(mapped(129937, 1).price().minor(), 538_900);
    }

    #[test]
    fn prices_are_read_digit_by_digit() {
        let w = |v: Value| whole_units(Some(&v));
        assert_eq!(w(json!("41.37")), Some(41));
        assert_eq!(w(json!("41.5")), Some(42));
        assert_eq!(w(json!("41.499999")), Some(41));
        assert_eq!(w(json!("0.000000")), Some(0));
        assert_eq!(w(json!("7")), Some(7));
        assert_eq!(w(json!(" 12.50 ")), Some(13));
        assert_eq!(w(json!(308.5)), Some(309));
        assert_eq!(w(json!(12)), Some(12));
        for bad in [
            json!("-1.00"),
            json!(""),
            json!(".5"),
            json!("1,50"),
            json!("1e3"),
            json!("1.2.3"),
            json!("1234567890123456"),
            json!(null),
            json!(true),
        ] {
            assert_eq!(w(bad.clone()), None, "{bad}");
        }
        assert_eq!(whole_units(None), None);
    }

    #[test]
    fn the_original_price_is_kept_only_when_it_is_higher_after_rounding() {
        let mut r = record(187401);
        r["price_without_reduction"] = json!("308.900000");
        assert_eq!(mapped_from(&r, 187401, 1).price_original(), None);
        r["price_without_reduction"] = json!("100.000000");
        assert_eq!(mapped_from(&r, 187401, 1).price_original(), None);
        r.as_object_mut().unwrap().remove("price_without_reduction");
        assert_eq!(mapped_from(&r, 187401, 1).price_original(), None);
        r["price_without_reduction"] = json!("cheap");
        assert_eq!(skipped(&r, 187401), SkipReason::Unreadable);
    }

    #[test]
    fn the_url_carries_the_ean_when_the_product_has_one() {
        assert_eq!(
            mapped(188525, 1).url(),
            "https://www.repasovnik.cz/iphone/188525-iphone-15-pro-max-256gb-prirodni-titan-195949048586.html"
        );
        assert_eq!(
            mapped(21307, 1).url(),
            "https://www.repasovnik.cz/prislusenstvi/21307-ochranny-kryt-vlastni-styl-skinzone-vlastni-styl-tough-pro-iphone-7-plus.html"
        );
    }

    #[test]
    fn the_category_path_runs_from_the_outermost_level_without_the_two_roots() {
        assert_eq!(
            mapped(188525, 1).category(),
            ["Mobily, Tablety, GPS", "Mobilní telefony", "iPhone"]
        );
        assert_eq!(mapped(187401, 1).category(), ["Auto & Moto", "Ostatní"]);
        // Filed under "all products" itself: no path, and the page hangs from
        // that level's address (checked against the page on 2026-11-26).
        let p = mapped(72491, 1);
        assert!(p.category().is_empty());
        assert_eq!(
            p.url(),
            "https://www.repasovnik.cz/kategorie/72491-tuhy-opalovaci-krem-senso-naturale-attivatore-solare-80g-8055776242415.html"
        );
    }

    #[test]
    fn a_product_with_no_usable_default_category_is_skipped_as_no_category() {
        // 188526 is inactive in the export and has category 0; switched on, it
        // is like the shop's five skipped products.
        let mut r = record(188526);
        r["active"] = json!("1");
        assert_eq!(skipped(&r, 188526), SkipReason::NoCategory);
        // Four of those five name a category the listing does not hold.
        r["id_category_default"] = json!(197);
        assert_eq!(skipped(&r, 188526), SkipReason::NoCategory);
        r.as_object_mut().unwrap().remove("id_category_default");
        assert_eq!(skipped(&r, 188526), SkipReason::NoCategory);
    }

    #[test]
    fn a_broken_category_tree_is_no_category() {
        let tree = Categories::from_answer(&json!({ "categories": [
            {"id": 1, "id_parent": 0, "level_depth": 0, "name": "Kořen", "link_rewrite": "koren"},
            {"id": 2, "id_parent": 1, "level_depth": 1, "name": "Vše", "link_rewrite": "vse"},
            {"id": 5, "id_parent": 6, "level_depth": 3, "name": "A", "link_rewrite": "a"},
            {"id": 6, "id_parent": 5, "level_depth": 2, "name": "B", "link_rewrite": "b"},
            {"id": 7, "id_parent": 99, "level_depth": "3", "name": "C", "link_rewrite": "c"},
            {"id": 8, "id_parent": 2, "level_depth": 2, "name": "D", "link_rewrite": ""},
            {"id": "9", "id_parent": "2", "level_depth": "2", "name": "Hry &amp; hračky", "link_rewrite": "hry"},
            {"id": 10, "name": "no parent"},
        ]}))
        .unwrap();
        assert_eq!(tree.place(5), None, "a cycle");
        assert_eq!(tree.place(7), None, "a parent the listing does not hold");
        assert_eq!(tree.place(8), None, "no address");
        assert_eq!(
            tree.place(10),
            None,
            "an entry that cannot be read is left out"
        );
        assert_eq!(
            tree.place(9),
            Some(Place {
                link_rewrite: "hry",
                path: vec!["Hry & hračky".to_string()]
            })
        );
        assert_eq!(
            Categories::from_answer(&json!([])).unwrap(),
            Categories::default()
        );
        assert!(Categories::from_answer(&json!({"categories": {}})).is_err());
        assert!(Categories::from_answer(&json!("x")).is_err());
    }

    #[test]
    fn the_parameters_come_from_the_table_and_the_text_from_the_rest() {
        let p = mapped(129937, 1);
        assert_eq!(p.features().len(), 15);
        assert_eq!(p.features()["Barva"], "Bílá");
        assert_eq!(p.features()["Hmotnost (kg)"], "4,7");
        assert_eq!(p.features()["Planetární systém míchání"], "Ano");
        assert!(p.features_text().contains("Barva: Bílá"));
        assert!(p.description().ends_with("Specifikace:"));
        assert!(!p.description().contains("Hnětací háky"));
        assert!(!p.description().contains('<'));
        // No table, no parameters.
        assert!(mapped(21307, 1).features().is_empty());
    }

    #[test]
    fn the_condition_is_the_shops_grade_name_or_nothing() {
        assert_eq!(
            mapped(188525, 1).condition(),
            Some("B - PŘEDVÁDĚCÍ Z VÝSTAV A VELETRHŮ")
        );
        assert_eq!(mapped(21307, 1).condition(), Some("A - ROZBALENÉ"));
        // `new_damaged_box` has no grade in these settings: no condition, not a skip.
        assert_eq!(mapped(72491, 1).condition(), None);
        let mut r = record(21307);
        r.as_object_mut().unwrap().remove("condition");
        assert_eq!(mapped_from(&r, 21307, 1).condition(), None);
    }

    #[test]
    fn the_warranty_comes_from_the_short_text_then_the_description_then_the_grade() {
        // Settings whose grades all promise 6 months, so a 12 or a 24 can only
        // have come from the product's own text.
        let six = PrestaShopSettings::new(SHOP, "K", Currency::parse("CZK").unwrap(), SHOP)
            .unwrap()
            .with_condition("new", grade("A - NOVÉ", 6))
            .unwrap()
            .with_condition("showroom_product", grade("B", 6))
            .unwrap();
        let warranty = |id: u64, r: &Value| {
            map_product(r, &six, &categories(), &rows(&[(id, 0, 1)]), now())
                .unwrap()
                .unwrap()
                .warranty_months()
        };
        // In `description_short` ("Testováno! Záruka 12 měsíců.").
        assert_eq!(warranty(188525, &record(188525)), Some(12));
        // Only in `description`.
        assert_eq!(warranty(41215, &record(41215)), Some(24));
        // In neither: the grade's.
        assert_eq!(warranty(21429, &record(21429)), Some(6));
        // The short text is read first: a different number there wins.
        let mut r = record(41215);
        r["description_short"] = json!("<p>Záruka 36 měsíců.</p>");
        assert_eq!(warranty(41215, &r), Some(36));
        // No text and no grade: none.
        assert_eq!(mapped(72491, 1).warranty_months(), None);
    }

    #[test]
    fn the_brand_is_a_non_empty_string_or_nothing() {
        assert_eq!(mapped(188525, 1).manufacturer(), Some("Apple"));
        // `false` in the export.
        assert_eq!(mapped(21307, 1).manufacturer(), None);
        let brand = |v: Value| {
            let mut r = record(188525);
            r["manufacturer_name"] = v;
            mapped_from(&r, 188525, 1)
                .manufacturer()
                .map(str::to_string)
        };
        // An object (2 products in DS-1's count; none in the saved export).
        assert_eq!(brand(json!({"id": "14", "name": "Apple"})), None);
        assert_eq!(brand(json!(null)), None);
        assert_eq!(brand(json!("  ")), None);
        assert_eq!(
            brand(json!("Black &amp; Decker")).as_deref(),
            Some("Black & Decker")
        );
    }

    #[test]
    fn text_fields_lose_their_markup_and_entities() {
        let p = mapped(28254, 1);
        assert_eq!(p.name(), "Taška na hračky Disney Minnie Play & Go- béžová");
        assert!(p.description().contains("vak na hračky značky Play & Go!"));
        assert!(p
            .description()
            .starts_with("Taška na hračky Disney Minnie Play & Go- béžová Stav produktu"));
        assert_eq!(p.reference(), Some("HR-taska-mini-play"));
    }

    #[test]
    fn caps_are_applied_instead_of_refusing_the_product() {
        let mut r = record(21429);
        r["name"] = json!("Ž".repeat(250));
        r["description"] = json!(format!("<p>{}</p>", "ř".repeat(5_000)));
        let p = mapped_from(&r, 21429, 1);
        assert_eq!(p.name().chars().count(), 200);
        assert_eq!(p.description().chars().count(), 4_000);
    }

    #[test]
    fn a_record_the_contract_refuses_is_skipped_with_the_field() {
        let mut r = record(21429);
        r["name"] = json!("<p> </p>");
        assert_eq!(skipped(&r, 21429), SkipReason::Invalid { field: "name" });
        let mut r = record(21429);
        r["reference"] = json!("R".repeat(65));
        assert_eq!(
            skipped(&r, 21429),
            SkipReason::Invalid { field: "reference" }
        );
        let mut r = record(21429);
        r["link_rewrite"] = json!("a b");
        assert_eq!(skipped(&r, 21429), SkipReason::Invalid { field: "url" });
    }

    #[test]
    fn a_record_missing_a_required_field_is_unreadable() {
        for field in ["active", "name", "link_rewrite", "final_price"] {
            let mut r = record(21429);
            r.as_object_mut().unwrap().remove(field);
            assert_eq!(skipped(&r, 21429), SkipReason::Unreadable, "{field}");
        }
        // Wrong types.
        for (field, value) in [
            ("name", json!(["x"])),
            ("description", json!(5)),
            ("ean13", json!({})),
            ("active", json!("yes")),
            ("final_price", json!("12 Kč")),
        ] {
            let mut r = record(21429);
            r[field] = value;
            assert_eq!(skipped(&r, 21429), SkipReason::Unreadable, "{field}");
        }
        // The optional ones may be missing.
        let mut r = record(21429);
        for field in [
            "reference",
            "description",
            "description_short",
            "condition",
            "manufacturer_name",
            "ean13",
        ] {
            r.as_object_mut().unwrap().remove(field);
        }
        let p = mapped_from(&r, 21429, 1);
        assert_eq!((p.reference(), p.description()), (None, ""));
        // No id, or no record at all: unreadable, and nobody's.
        let mut r = record(21429);
        r.as_object_mut().unwrap().remove("id");
        assert_eq!(
            map_with(&r, &rows(&[(21429, 0, 1)])),
            Err(Skipped {
                id: None,
                reason: SkipReason::Unreadable
            })
        );
        assert_eq!(
            map_with(&json!("x"), &StockRows::default()).map_err(|s| s.id),
            Err(None)
        );
        assert_eq!(
            map_with(&json!({"id": 0}), &StockRows::default()).map_err(|s| s.id),
            Err(None)
        );
    }

    #[test]
    fn ids_and_flags_are_read_from_numbers_and_from_strings() {
        let mut r = record(21429);
        r["id"] = json!("21429");
        r["active"] = json!(1);
        r["id_category_default"] = json!("200");
        assert_eq!(mapped_from(&r, 21429, 1).id().as_str(), "21429");
        r["active"] = json!(true);
        assert_eq!(mapped_from(&r, 21429, 1).id().as_str(), "21429");
        let numbers = StockRows::from_answer(&json!({"stock_availables": [
            {"id_product": 21429, "id_product_attribute": 0, "quantity": 2}]}))
        .unwrap();
        assert_eq!(numbers.pieces(21429), Some(2));
    }

    #[test]
    fn an_external_warehouse_product_maps_like_any_other() {
        // EXT reference, its own `quantity` field 0, two pieces in its stock row.
        assert_eq!(record(188525)["quantity"], json!(0));
        let p = mapped(188525, 2);
        assert_eq!(p.reference(), Some("EXTMOV-7482-A-2149"));
        assert_eq!(p.availability(), Availability::InStock);
        assert_eq!(p.quantity(), Some(Quantity::new(2)));
        assert!(p
            .description()
            .contains("Tento produkt máme na našem externím skladu"));
    }

    #[test]
    fn the_quantity_is_the_stock_row_never_the_products_own_field() {
        // 187401's own field says 1.
        assert_eq!(record(187401)["quantity"], json!(1));
        let p = mapped(187401, 4);
        assert_eq!(p.quantity(), Some(Quantity::new(4)));
        assert_eq!(
            (p.updated_at(), p.stock_checked_at(), p.gone_at()),
            (now(), now(), None)
        );
        // Its row at zero: sold, so not on offer, although its field still says 1.
        assert_eq!(
            map_with(&record(187401), &rows(&[(187401, 0, 0)])),
            Ok(None)
        );
        // No row at all: not on offer.
        assert_eq!(map_with(&record(187401), &StockRows::default()), Ok(None));
    }

    #[test]
    fn a_negative_row_reads_as_zero() {
        let stock = rows(&[(187401, 0, -2)]);
        assert_eq!(stock.pieces(187401), Some(0));
        assert_eq!(map_with(&record(187401), &stock), Ok(None));
    }

    #[test]
    fn a_row_for_a_combination_is_ignored() {
        let stock = rows(&[(187401, 5, 3)]);
        assert_eq!(stock.pieces(187401), None);
        assert_eq!(map_with(&record(187401), &stock), Ok(None));
        let stock = rows(&[(187401, 5, 3), (187401, 0, 1), (187401, 0, 7)]);
        assert_eq!(
            stock.pieces(187401),
            Some(1),
            "the product's own row, the first one"
        );
    }

    #[test]
    fn a_stock_row_that_cannot_be_read_fails_the_listing() {
        assert_eq!(
            StockRows::from_answer(&json!([])).unwrap(),
            StockRows::default()
        );
        for bad in [
            json!({"stock_availables": [{"id_product": 1, "quantity": 1}]}),
            json!({"stock_availables": [{"id_product": 1, "id_product_attribute": 0, "quantity": "many"}]}),
            json!({"stock_availables": [{"id_product": 0, "id_product_attribute": 0, "quantity": 1}]}),
            json!({"stock_availables": ["x"]}),
            json!({"stock_availables": {}}),
            json!({"products": []}),
        ] {
            assert!(
                matches!(
                    StockRows::from_answer(&bad),
                    Err(DatastoreError::ShopUnavailable { .. })
                ),
                "{bad}"
            );
        }
    }

    #[test]
    fn an_inactive_product_is_not_on_offer_even_with_stock() {
        let mut r = record(187401);
        r["active"] = json!("0");
        assert_eq!(map_with(&r, &rows(&[(187401, 0, 5)])), Ok(None));
        // Not on offer is decided first: a broken inactive record is absent,
        // not skipped.
        r.as_object_mut().unwrap().remove("name");
        assert_eq!(map_with(&r, &rows(&[(187401, 0, 5)])), Ok(None));
    }

    #[test]
    fn an_empty_date_upd_fails_nothing() {
        let mut r = record(188526);
        assert_eq!(r["date_upd"], json!("0000-00-00 00:00:00"));
        r["active"] = json!("1");
        r["id_category_default"] = json!(53);
        let p = mapped_from(&r, 188526, 1);
        assert_eq!(p.manufacturer(), None, "null in the export");
        assert_eq!(p.category(), ["Bílá elektronika", "Malé spotřebiče"]);
    }

    #[test]
    fn every_fixture_on_offer_maps() {
        let all: Value = serde_json::from_str(PRODUCTS).unwrap();
        let mut products = 0;
        let mut absent = 0;
        for r in all["products"].as_array().unwrap() {
            let id = r["id"].as_u64().unwrap();
            match map_with(r, &rows(&[(id, 0, 1)])) {
                Ok(Some(p)) => {
                    assert_eq!(p.id().as_str(), id.to_string());
                    products += 1;
                }
                Ok(None) => absent += 1,
                Err(skip) => panic!("{id}: {skip:?}"),
            }
        }
        // 188526 is inactive in the export.
        assert_eq!((products, absent), (8, 1));
    }
}
