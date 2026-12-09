//! The importer's runs against a real Meilisearch, with the in-memory shop:
//! `init`, two comparisons (the first fills the empty index), a quick sync,
//! then a full sync and a filtered search after its swap, each through the
//! keys `init` made. The full sync goes last so that the questions before it
//! are answered even when it fails.
//!
//! It also answers what DS-5b left open: whether the import key, scoped to
//! exact index names, can confirm a swap and so finish a full sync (it
//! cannot read the swap task, so it sees the swap through a task of
//! `_products_next` that reads under the live name afterwards);
//! whether `documents/delete-batch` deletes; and the task error codes
//! `index_already_exists` and `index_not_found`.
//!
//! Ignored by default. To run it, with a service on `127.0.0.1:7700`:
//!
//! ```text
//! NS_MEILI_MASTER_KEY=<the master key> \
//!   cargo test -p ns-datastore --test live_sync -- --ignored --nocapture
//! ```
//!
//! `NS_MEILI_URL` names another address. Every index starts with a throwaway
//! prefix `nsds5c_<nanos>`; the indexes and both keys are deleted at the end,
//! also when the test fails. No key is printed.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Live tests take their service address and key from the environment.
#![allow(clippy::disallowed_methods)]

use nsdatastore::{
    ApiKey, AuthScheme, DatastoreError, EnvName, Filter, Force, Importer, IndexNames, IndexUid,
    KeepSold, MeiliClient, MemorySource, Method, Outcome, Product, ProductId, Quantity, Request,
    ReqwestTransport, SearchQuery, SearchTransport, Secrets, Stock, UnixSeconds,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const WAIT: Duration = Duration::from_secs(30);
const DAY: u64 = 86_400;

#[derive(Clone)]
struct Ctx {
    url: String,
    master: ApiKey,
    prefix: String,
    dir: PathBuf,
}

fn product(id: &str, name: &str, pieces: u32, category: &str) -> Product {
    serde_json::from_value(json!({
        "v": 1, "id": id, "reference": null, "name": name,
        "description": "Popis výrobku pro živou zkoušku importu.",
        "price_minor": 10_000, "price_original_minor": null, "currency": "CZK",
        "availability": "in_stock", "quantity": pieces, "gone_at": null,
        "condition": null, "warranty_months": null, "category": [category],
        "manufacturer": null, "features": {}, "features_text": "",
        "url": format!("https://shop.example/{id}.html"),
        "updated_at": 1_795_000_000u64, "stock_checked_at": 1_795_000_000u64,
    }))
    .unwrap()
}

fn id(s: &str) -> ProductId {
    ProductId::parse(s).unwrap()
}

fn client(ctx: &Ctx, key: ApiKey) -> MeiliClient {
    MeiliClient::new(Arc::new(ReqwestTransport::new(&ctx.url).unwrap()), key)
}

fn names(ctx: &Ctx) -> IndexNames {
    IndexNames::new(&IndexUid::parse(&ctx.prefix).unwrap()).unwrap()
}

fn env(name: &str) -> EnvName {
    EnvName::parse("live test", name).unwrap()
}

/// Every document of the index, in full, read with `client`.
async fn documents(client: &MeiliClient, index: &IndexUid) -> Vec<Product> {
    let page = client
        .fetch_documents::<Product>(index, &Filter::new(), &[], 0, 1_000)
        .await
        .unwrap();
    assert_eq!(page.skipped, 0);
    page.documents
}

fn ids_of(products: &[Product]) -> Vec<String> {
    let mut ids: Vec<String> = products
        .iter()
        .map(|p| p.id().as_str().to_string())
        .collect();
    ids.sort();
    ids
}

async fn body(ctx: Ctx) {
    let n = names(&ctx);
    let env_path = ctx.dir.join(".env");
    let (search_env, import_env) = (env("NSDS5C_SEARCH_KEY"), env("NSDS5C_IMPORT_KEY"));

    // init, with the master key, writing both keys into the temp `.env`. The
    // environment handed in is empty, so no exported variable interferes.
    let master = client(&ctx, ctx.master.clone());
    master.health().await.unwrap();
    let secrets = Secrets::load(&env_path, |_| None).unwrap();
    let init = Importer::new(&master, &n, KeepSold::days(7))
        .init(&env_path, &secrets, &search_env, &import_env)
        .await
        .unwrap();
    println!("{init}");
    let secrets = Secrets::load(&env_path, |_| None).unwrap();
    let import = client(&ctx, secrets.key(&import_env).unwrap());
    let search = client(&ctx, secrets.key(&search_env).unwrap());
    let importer = Importer::new(&import, &n, KeepSold::days(7));

    // A shop of three, read in pages of two.
    let shop = MemorySource::new(vec![
        product("1", "Bezdrátová sluchátka", 2, "Sluchátka"),
        product("2", "Mini PC", 1, "Počítače"),
        product("3", "Notebook", 1, "Počítače"),
    ])
    .unwrap()
    .with_page_size(2);
    let t0 = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    // The full sync goes last: whether the import key can finish one is the
    // open question, and everything before it is answered either way.
    // Here a comparison fills the empty index: every id on offer is fetched.
    let compared = match importer
        .compare(&shop, UnixSeconds::new(t0), Force::No)
        .await
        .unwrap()
    {
        Outcome::Done(report) => report,
        other => panic!("the first comparison did not finish: {other:?}"),
    };
    println!("{compared}");
    assert_eq!((compared.fetched, compared.sold), (3, 0));

    // A comparison: item 2 sold, item 4 newly listed.
    shop.remove(&id("2"));
    shop.put(product("4", "Tablet", 3, "Tablety")).unwrap();
    let t1 = t0 + 60;
    let compared = match importer
        .compare(&shop, UnixSeconds::new(t1), Force::No)
        .await
        .unwrap()
    {
        Outcome::Done(report) => report,
        other => panic!("the comparison did not finish: {other:?}"),
    };
    println!("{compared}");
    assert_eq!((compared.fetched, compared.sold), (1, 1));
    let docs = documents(&import, &n.products).await;
    assert_eq!(ids_of(&docs), ["1", "2", "3", "4"]);
    let two = docs.iter().find(|p| p.id() == &id("2")).unwrap();
    assert_eq!(two.gone_at(), Some(UnixSeconds::new(t1)));

    // A quick sync eight days on: a count changed, and the sold item 2 is
    // past the seven days kept, so it is deleted through delete-batch.
    shop.set_stock(&id("1"), Stock::Available(Some(Quantity::new(1))))
        .unwrap();
    let t2 = t1 + 8 * DAY;
    let quick = match importer.quick(&shop, UnixSeconds::new(t2)).await.unwrap() {
        Outcome::Done(report) => report,
        other => panic!("the quick sync did not finish: {other:?}"),
    };
    println!("{quick}");
    assert_eq!(quick.deleted, 1);
    let docs = documents(&import, &n.products).await;
    assert_eq!(ids_of(&docs), ["1", "3", "4"]);
    println!("ANSWER delete-batch: the expired item was deleted by id");
    let one = docs.iter().find(|p| p.id() == &id("1")).unwrap();
    assert_eq!(one.quantity().map(|q| q.get()), Some(1));

    // The task error codes the importer matches on.
    let task = import.create_index(&n.products).await.unwrap();
    match import.wait_task(task, WAIT).await {
        Err(DatastoreError::TaskFailed { code, .. }) => {
            println!("ANSWER create of an existing index: task failed with code {code:?}");
            assert_eq!(code, "index_already_exists");
        }
        other => panic!("creating an existing index: {other:?}"),
    }
    match import.delete_index(&n.products_next).await {
        Ok(task) => match import.wait_task(task, WAIT).await {
            Err(DatastoreError::TaskFailed { code, .. }) => {
                println!(
                    "ANSWER delete of a missing index: accepted, task failed with code {code:?}"
                );
                assert_eq!(code, "index_not_found");
            }
            other => panic!("deleting a missing index: {other:?}"),
        },
        Err(DatastoreError::MissingIndex { index }) => {
            println!("ANSWER delete of a missing index: refused at once as missing ({index})");
        }
        Err(e) => panic!("deleting a missing index: {e:?}"),
    }

    // The import key reaches no index outside its exact names.
    let stranger = IndexUid::parse(&format!("{}_other", ctx.prefix)).unwrap();
    match import.create_index(&stranger).await {
        Err(DatastoreError::Auth { code }) => {
            println!(
                "the import key may not create {}: {code}",
                stranger.as_str()
            )
        }
        other => panic!("the import key created an index outside its names: {other:?}"),
    }

    // The full sync with the import key: creates `_products_next`, fills it,
    // swaps it in and sees the swap through its settings task, which then
    // reads under `_products`. The open question of DS-5b.
    let t3 = t2 + 60;
    let full = match importer
        .full_sync(&shop, UnixSeconds::new(t3), Force::No)
        .await
    {
        Ok(Outcome::Done(report)) => report,
        Ok(other) => panic!("the full sync did not finish: {other:?}"),
        Err(e) => {
            println!("ANSWER swap: the full sync with the exact-name import key failed: {e:?}");
            panic!("the full sync with the exact-name import key failed: {e:?}")
        }
    };
    println!("{full}");
    println!(
        "ANSWER swap: the exact-name import key saw the swap through the settings task of _products_next and finished the full sync"
    );
    assert_eq!((full.written, full.offered), (3, 3));

    // A filtered search after the swap, with the search key: the settings
    // came across with the documents.
    let page = search
        .search::<Product>(
            &n.products,
            &SearchQuery {
                q: String::new(),
                filter: Filter::new()
                    .is("availability", "in_stock")
                    .is("category", "Počítače"),
                sort: None,
                limit: 10,
                excerpt: None,
            },
        )
        .await
        .unwrap();
    let hits: Vec<&str> = page.hits.iter().map(|h| h.doc.id().as_str()).collect();
    assert_eq!(hits, ["3"]);
    let page = search
        .search::<Product>(
            &n.products,
            &SearchQuery {
                q: "sluchatka".into(),
                filter: Filter::new().is("availability", "in_stock"),
                sort: None,
                limit: 10,
                excerpt: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(page.hits.len(), 1);
    // The old index, swapped out to `_products_next`, was deleted.
    assert!(matches!(
        import.count(&n.products_next, &Filter::new()).await,
        Err(DatastoreError::MissingIndex { .. })
    ));

    let status = importer.status().await.unwrap();
    println!("{status}");
    assert_eq!(status.in_stock, 3);
    assert_eq!(status.state.last_quick, Some(UnixSeconds::new(t2)));
    assert_eq!(status.state.last_full, Some(UnixSeconds::new(t3)));
    assert_eq!(importer.state().await.unwrap(), status.state);
}

/// Deletes the indexes of the prefix and the keys named after it, with the
/// master key, whatever the body left. Returns how many keys it deleted.
async fn cleanup(ctx: &Ctx) -> usize {
    let n = names(ctx);
    let master = client(ctx, ctx.master.clone());
    let stranger = IndexUid::parse(&format!("{}_other", ctx.prefix)).unwrap();
    for index in [
        &n.products,
        &n.products_next,
        &n.info,
        &n.info_next,
        &n.sync,
        &stranger,
    ] {
        if let Ok(task) = master.delete_index(index).await {
            let _ = master.wait_task(task, WAIT).await;
        }
    }
    let transport = ReqwestTransport::new(&ctx.url).unwrap();
    let send = |method, path: String| {
        let transport = &transport;
        let key = &ctx.master;
        async move {
            transport
                .send(Request {
                    method,
                    path: &path,
                    key,
                    scheme: AuthScheme::Bearer,
                    body: None,
                    timeout: WAIT,
                })
                .await
        }
    };
    let Ok(keys) = send(Method::Get, "/keys?limit=1000".into()).await else {
        return 0;
    };
    let ours = [
        format!("{} search", ctx.prefix),
        format!("{} import", ctx.prefix),
    ];
    let mut deleted = 0;
    for key in keys.body["results"].as_array().into_iter().flatten() {
        let named_ours = key["name"]
            .as_str()
            .is_some_and(|name| ours.iter().any(|o| o == name));
        if let (true, Some(uid)) = (named_ours, key["uid"].as_str()) {
            if let Ok(r) = send(Method::Delete, format!("/keys/{uid}")).await {
                if r.status == 204 {
                    deleted += 1;
                }
            }
        }
    }
    deleted
}

#[tokio::test]
#[ignore = "needs a running Meilisearch and NS_MEILI_MASTER_KEY"]
async fn the_importer_keeps_a_real_index_fresh_from_the_memory_shop() {
    let url = std::env::var("NS_MEILI_URL").unwrap_or_else(|_| "http://127.0.0.1:7700".into());
    let master =
        ApiKey::new(std::env::var("NS_MEILI_MASTER_KEY").expect("NS_MEILI_MASTER_KEY is not set"))
            .unwrap();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = tempfile::tempdir().unwrap();
    let ctx = Ctx {
        url,
        master,
        prefix: format!("nsds5c_{nanos}"),
        dir: dir.path().to_path_buf(),
    };
    println!("prefix {}", ctx.prefix);

    // The body in its own task, so that a failed assertion still reaches
    // the cleanup below.
    let outcome = tokio::spawn(body(ctx.clone())).await;
    let deleted = cleanup(&ctx).await;
    println!("cleanup: {deleted} keys deleted");
    if let Err(e) = outcome {
        std::panic::resume_unwind(e.into_panic());
    }
    assert_eq!(deleted, 2, "both keys init made are deleted");
}
