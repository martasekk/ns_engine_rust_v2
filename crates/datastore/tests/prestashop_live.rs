//! The PrestaShop source against the real shop, so that the shapes its unit
//! tests write by hand (the stock rows, the by-id reads, the light listing,
//! the order lines and the shop's refusal) are the shapes the shop sends.
//!
//! Ignored by default. It only reads, and keeps to the light requests: no
//! full export and no listing of every active id. To run it:
//!
//! ```text
//! NS_PRESTASHOP_KEY=<the shop's GET-only key> \
//!   cargo test -p ns-datastore --test prestashop_live -- --ignored --nocapture
//! ```
//!
//! `NS_PRESTASHOP_URL` names another shop (default `https://www.repasovnik.cz`).
//! It prints counts, ids and timings, never the key or a body.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Live tests take their service address and key from the environment.
#![allow(clippy::disallowed_methods)]

use nsdatastore::{
    ApiKey, AuthScheme, Currency, DatastoreError, Method, OrderLines, PrestaShopSettings,
    PrestaShopSource, ProductId, Request, ReqwestTransport, SearchTransport, ShopSource, Stock,
    StockCheck, StockView, UnixSeconds,
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn now() -> UnixSeconds {
    UnixSeconds::new(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
}

#[tokio::test]
#[ignore = "reads the live shop; needs NS_PRESTASHOP_KEY"]
async fn the_source_reads_the_real_shop_in_the_shapes_its_unit_tests_assume() {
    let url = std::env::var("NS_PRESTASHOP_URL")
        .unwrap_or_else(|_| "https://www.repasovnik.cz".to_string());
    let key = ApiKey::new(std::env::var("NS_PRESTASHOP_KEY").expect("NS_PRESTASHOP_KEY")).unwrap();
    let settings = PrestaShopSettings::new(
        &url,
        "NS_PRESTASHOP_KEY",
        Currency::parse("CZK").unwrap(),
        &url,
    )
    .unwrap()
    .with_order_lines(OrderLines::On);
    let source = PrestaShopSource::connect(settings, key.clone())
        .unwrap()
        .with_live_timeout(Duration::from_secs(5));

    // The first call: a mark, the newest line, and every stock row above zero.
    let started = Instant::now();
    let start = source.changes(None, now()).await.unwrap();
    let StockView::Complete(levels) = &start.stock else {
        panic!("the first call gave no complete view");
    };
    println!(
        "start: {} rows above zero, {} products read, in {:?}",
        levels.len(),
        start.products.len(),
        started.elapsed()
    );
    assert!(levels.len() > 100, "a shop with stock");
    assert!(start.products.is_empty());

    // Two products on offer: the first ids of the view that the live check
    // confirms (a row above zero can belong to an inactive product).
    let candidates: Vec<ProductId> = levels.iter().take(40).map(|l| l.id().clone()).collect();
    let started = Instant::now();
    let checked = source.stock_for(&candidates).await.unwrap();
    println!(
        "stock_for of {} ids in {:?}",
        candidates.len(),
        started.elapsed()
    );
    assert_eq!(checked.len(), candidates.len());
    let on_offer: Vec<ProductId> = checked
        .iter()
        .filter(|l| matches!(l.stock(), Stock::Available(Some(_))))
        .take(2)
        .map(|l| l.id().clone())
        .collect();
    assert_eq!(on_offer.len(), 2, "two of the first 40 are on offer");

    // Their full records by id, mapped, with both prices and their stock rows.
    let started = Instant::now();
    let page = source.products(&on_offer, now()).await.unwrap();
    println!(
        "products {:?}: {} mapped, {} skipped, in {:?}",
        on_offer.iter().map(ProductId::as_str).collect::<Vec<_>>(),
        page.products.len(),
        page.skipped.len(),
        started.elapsed()
    );
    assert_eq!(page.products.len() + page.skipped.len(), 2);
    for product in &page.products {
        assert!(product.price().minor() > 0, "{}", product.id().as_str());
        assert!(product.url().starts_with(&format!("{url}/")));
        let level = checked.iter().find(|l| l.id() == product.id()).unwrap();
        assert_eq!(level.stock(), Stock::Available(product.quantity()));
        println!(
            "  {}: {} minor, original {:?}, {} pieces, {} parameters, condition value mapped: {}",
            product.id().as_str(),
            product.price().minor(),
            product.price_original().map(|m| m.minor()),
            product.quantity().map_or(0, |q| q.get()),
            product.features().len(),
            product.condition().is_some()
        );
    }

    // The quick sync from the starting cursor: the light listing from a
    // minute before the mark, and the order lines after the newest.
    let started = Instant::now();
    let next = source.changes(Some(&start.cursor), now()).await.unwrap();
    println!(
        "changes: {} written, {} skipped, {} gone, view {}, in {:?}",
        next.products.len(),
        next.skipped.len(),
        next.gone.len(),
        match &next.stock {
            StockView::Partial(l) => format!("partial of {}", l.len()),
            StockView::Complete(l) => format!("complete of {}", l.len()),
        },
        started.elapsed()
    );

    // The shop's refusal of a resource the key may not read, as the source
    // reads it from order lines: a 401 whose JSON carries code 26.
    let transport = ReqwestTransport::without_redirects(&url).unwrap();
    let refused = transport
        .send(Request {
            method: Method::Get,
            path: "/api/orders?display=%5Bid%5D&limit=1&output_format=JSON",
            key: &key,
            scheme: AuthScheme::Basic,
            body: None,
            timeout: Duration::from_secs(10),
        })
        .await
        .unwrap();
    let code = refused.body["errors"][0]["code"].clone();
    println!("orders: HTTP {}, code {code}", refused.status);
    assert_eq!(refused.status, 401);
    assert_eq!(code, serde_json::json!(26));

    // The address without www redirects, and the source says so.
    if let Some(bare) = url.strip_prefix("https://www.") {
        let bare = format!("https://{bare}");
        let settings = PrestaShopSettings::new(
            &bare,
            "NS_PRESTASHOP_KEY",
            Currency::parse("CZK").unwrap(),
            &bare,
        )
        .unwrap();
        let source = PrestaShopSource::connect(settings, key).unwrap();
        let e = source.stock_for(&on_offer).await.unwrap_err();
        println!("without www: {e}");
        assert!(matches!(e, DatastoreError::ShopUnavailable { .. }), "{e:?}");
    }
}
