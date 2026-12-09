//! The client against a real Meilisearch, so that the shapes its unit tests
//! assert are the shapes the service takes.
//!
//! Ignored by default. To run it, with a service on `127.0.0.1:7700`:
//!
//! ```text
//! NS_MEILI_KEY=<a key that may create and delete indexes> \
//!   cargo test -p ns-datastore --test live_meili -- --ignored
//! ```
//!
//! `NS_MEILI_URL` names another address. It creates and deletes two indexes
//! called `nsdatastore_livetest` and `nsdatastore_livetest_next`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Live tests take their service address and key from the environment.
#![allow(clippy::disallowed_methods)]

use nsdatastore::{
    ApiKey, Availability, DatastoreError, Excerpt, Filter, IndexSettings, IndexUid, MeiliClient,
    Order, Product, ProductId, ReqwestTransport, SearchPage, SearchQuery, Sort, StockPatch,
    UnixSeconds,
};
use std::sync::Arc;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(20);

fn product(id: &str, name: &str, price_minor: u64, category: &str) -> Product {
    serde_json::from_value(serde_json::json!({
        "v": 1, "id": id, "reference": null, "name": name,
        "description": "Popis produktu pro živou zkoušku klienta.",
        "price_minor": price_minor, "price_original_minor": null, "currency": "CZK",
        "availability": "in_stock", "quantity": 1, "gone_at": null,
        "condition": null, "warranty_months": null, "category": [category],
        "manufacturer": null, "features": {},
        "url": format!("https://shop.example/{id}.html"),
        "updated_at": 1_795_000_000u64, "stock_checked_at": 1_795_000_000u64,
    }))
    .unwrap()
}

fn ids(page: &SearchPage<Product>) -> Vec<String> {
    page.hits
        .iter()
        .map(|hit| hit.doc.id().as_str().to_string())
        .collect()
}

fn query(q: &str, filter: Filter) -> SearchQuery {
    SearchQuery {
        q: q.into(),
        filter,
        sort: None,
        limit: 10,
        excerpt: None,
    }
}

fn in_stock() -> Filter {
    Filter::new().is("availability", "in_stock")
}

#[tokio::test]
#[ignore = "needs a running Meilisearch and NS_MEILI_KEY"]
async fn the_client_does_against_a_real_service_what_its_unit_tests_say() {
    let url = std::env::var("NS_MEILI_URL").unwrap_or_else(|_| "http://127.0.0.1:7700".into());
    let key = ApiKey::new(std::env::var("NS_MEILI_KEY").expect("NS_MEILI_KEY is not set")).unwrap();
    let client = MeiliClient::new(Arc::new(ReqwestTransport::new(&url).unwrap()), key);
    client.health().await.unwrap();

    let live = IndexUid::parse("nsdatastore_livetest").unwrap();
    let next = IndexUid::parse("nsdatastore_livetest_next").unwrap();
    // What an earlier run that failed may have left behind.
    for index in [&live, &next] {
        if let Ok(task) = client.delete_index(index).await {
            let _ = client.wait_task(task, WAIT).await;
        }
    }

    assert_eq!(
        client
            .search::<Product>(&live, &query("", Filter::new()))
            .await
            .unwrap_err(),
        DatastoreError::MissingIndex {
            index: live.as_str().into()
        }
    );

    for index in [&live, &next] {
        let task = client.create_index(index).await.unwrap();
        client.wait_task(task, WAIT).await.unwrap();
        let task = client
            .update_settings(index, &IndexSettings::PRODUCTS)
            .await
            .unwrap();
        client.wait_task(task, WAIT).await.unwrap();
    }

    let odd_category = "Řada \"A\" \\ B AND gone_at > 0";
    let documents = vec![
        product("1", "Bezdrátová sluchátka Example", 440_400, "Sluchátka"),
        product("2", "Řadicí páka Example", 298_200, odd_category),
        product("3", "Mini PC Example", 367_100, "Počítače"),
    ];
    let tasks = client.add_documents(&live, &documents).await.unwrap();
    client.wait_all(&tasks, WAIT).await.unwrap();

    // Everything on offer, cheapest first, and each hit reads back as a Product.
    let mut cheapest_first = query("", in_stock());
    cheapest_first.sort = Some(Sort {
        field: "price_minor",
        order: Order::Ascending,
    });
    let page: SearchPage<Product> = client.search(&live, &cheapest_first).await.unwrap();
    assert_eq!(ids(&page), ["2", "3", "1"]);
    assert_eq!(page.skipped, 0);
    assert_eq!(page.estimated_total, 3);

    // A value full of quotes, a backslash and filter words is one value.
    let page = client
        .search::<Product>(&live, &query("", in_stock().is("category", odd_category)))
        .await
        .unwrap();
    assert_eq!(ids(&page), ["2"]);

    // Words without diacritics, a price range, and an excerpt.
    let mut priced = query(
        "sluchatka",
        in_stock()
            .at_least("price_minor", 400_000)
            .at_most("price_minor", 500_000),
    );
    priced.excerpt = Some(Excerpt {
        field: "description",
        words: 3,
    });
    let page = client.search::<Product>(&live, &priced).await.unwrap();
    assert_eq!(ids(&page), ["1"]);
    assert!(page.hits[0].excerpt.is_some());
    let none = client
        .search::<Product>(
            &live,
            &query("sluchatka", in_stock().below("price_minor", 400_000)),
        )
        .await
        .unwrap();
    assert!(ids(&none).is_empty());

    // A sale: the stock fields change, the rest of the document stays.
    let sold = StockPatch::sold_out(
        ProductId::parse("1").unwrap(),
        UnixSeconds::new(1_795_000_100),
    );
    let tasks = client.update_stock(&live, &[sold]).await.unwrap();
    client.wait_all(&tasks, WAIT).await.unwrap();
    let page = client
        .search::<Product>(&live, &query("sluchatka", in_stock()))
        .await
        .unwrap();
    assert!(ids(&page).is_empty());
    let page = client
        .search::<Product>(
            &live,
            &query("sluchatka", Filter::new().is("availability", "sold_out")),
        )
        .await
        .unwrap();
    assert_eq!(ids(&page), ["1"]);
    assert_eq!(page.skipped, 0, "a patched product must still read back");
    let gone = &page.hits[0].doc;
    assert_eq!(gone.availability(), Availability::SoldOut);
    assert_eq!(gone.gone_at(), Some(UnixSeconds::new(1_795_000_100)));
    assert_eq!(gone.name(), "Bezdrátová sluchátka Example");

    // A write the service accepts and then fails is reported as failed.
    let tasks = client
        .add_documents(&live, &[serde_json::json!({ "name": "no id" })])
        .await
        .unwrap();
    assert!(matches!(
        client.wait_all(&tasks, WAIT).await,
        Err(DatastoreError::TaskFailed { .. })
    ));

    // Sold items past their keep time are deleted by a condition.
    let expired = Filter::new()
        .is("availability", "sold_out")
        .below("gone_at", 1_795_000_200);
    let task = client.delete_by_filter(&live, &expired).await.unwrap();
    client.wait_task(task, WAIT).await.unwrap();
    let mut left = ids(&client
        .search::<Product>(&live, &query("", Filter::new()))
        .await
        .unwrap());
    left.sort();
    assert_eq!(left, ["2", "3"]);

    // A swap replaces the live contents in one step.
    let tasks = client
        .add_documents(&next, &[product("9", "Nová položka", 100, "Ostatní")])
        .await
        .unwrap();
    client.wait_all(&tasks, WAIT).await.unwrap();
    let task = client.swap_indexes(&live, &next).await.unwrap();
    client.wait_task(task, WAIT).await.unwrap();
    let page = client
        .search::<Product>(&live, &query("", Filter::new()))
        .await
        .unwrap();
    assert_eq!(ids(&page), ["9"]);

    // A key the service does not know.
    let stranger = MeiliClient::new(
        Arc::new(ReqwestTransport::new(&url).unwrap()),
        ApiKey::new("not-the-key").unwrap(),
    );
    assert!(matches!(
        stranger
            .search::<Product>(&live, &query("", Filter::new()))
            .await,
        Err(DatastoreError::Auth { .. })
    ));

    for index in [&live, &next] {
        let task = client.delete_index(index).await.unwrap();
        client.wait_task(task, WAIT).await.unwrap();
    }
}
