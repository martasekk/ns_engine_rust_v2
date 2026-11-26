//! The runs end to end: the in-memory source on one side, the scripted
//! transport on the other, and the requests the index received asserted in
//! order. That these pass with `MemorySource` is the test that the importer
//! needs nothing one platform has.

use super::*;
use crate::config::ENV_FILE;
use crate::contract::Availability;
use crate::shop::{MemorySource, Stock};
use crate::transport::{ApiKey, Method, Response, ScriptedTransport, TransportFailure};
use serde_json::{json, Value};
use std::sync::Arc;

type Reply = Result<Response, TransportFailure>;

const NOW: u64 = 1_795_100_000;
const DAY: u64 = 86_400;
/// Sold eight days ago: past the default retention of seven.
const EXPIRED: u64 = NOW - 8 * DAY;
const RECENT: u64 = NOW - DAY;

pub(crate) const SYNC_READ: &str = "/indexes/acme_sync/documents/fetch";
pub(crate) const PRODUCTS_READ: &str = "/indexes/acme_products/documents/fetch";
const PRODUCTS: &str = "/indexes/acme_products/documents";
const DELETE: &str = "/indexes/acme_products/documents/delete-batch";
pub(crate) const STORE: &str = "/indexes/acme_sync/documents";

fn now() -> UnixSeconds {
    UnixSeconds::new(NOW)
}

fn id(s: &str) -> ProductId {
    ProductId::parse(s).unwrap()
}

fn product_json(id: &str, pieces: u32) -> Value {
    json!({
        "v": 1, "id": id, "reference": null, "name": format!("Výrobek {id}"), "description": "",
        "price_minor": 10_000, "price_original_minor": null, "currency": "CZK",
        "availability": "in_stock", "quantity": pieces, "gone_at": null,
        "condition": null, "warranty_months": null, "category": ["Zboží"],
        "manufacturer": null, "features": {}, "features_text": "",
        "url": format!("https://shop.example/{id}.html"),
        "updated_at": 1_795_000_000u64, "stock_checked_at": 1_795_000_000u64,
    })
}

fn product(id: &str, pieces: u32) -> Product {
    serde_json::from_value(product_json(id, pieces)).unwrap()
}

pub(crate) fn stock(id: &str, pieces: u32) -> Value {
    json!({ "id": id, "availability": "in_stock", "quantity": pieces, "gone_at": null })
}

pub(crate) fn sold(id: &str, gone_at: u64) -> Value {
    json!({ "id": id, "availability": "sold_out", "quantity": 0, "gone_at": gone_at })
}

fn state_doc(cursor: &str) -> Value {
    json!({ "id": "state", "cursor": cursor, "skipped_ids": [], "skips": {} })
}

pub(crate) fn names() -> IndexNames {
    IndexNames::new(&IndexUid::parse("acme").unwrap()).unwrap()
}

/// The replies the index gives, in order. Every write is answered `202` and
/// then, on its task's first poll, `succeeded`.
pub(crate) struct Script {
    replies: Vec<Reply>,
    task: u64,
}

impl Script {
    pub(crate) fn new() -> Self {
        Self {
            replies: Vec::new(),
            task: 0,
        }
    }

    pub(crate) fn docs(mut self, results: Vec<Value>) -> Self {
        let total = results.len();
        self.replies.push(ScriptedTransport::reply(
            200,
            json!({ "results": results, "offset": 0, "limit": 1000, "total": total }),
        ));
        self
    }

    fn reply(mut self, status: u16, body: Value) -> Self {
        self.replies.push(ScriptedTransport::reply(status, body));
        self
    }

    fn accepted(&mut self) -> u64 {
        self.task += 1;
        self.replies.push(ScriptedTransport::reply(
            202,
            json!({ "taskUid": self.task, "status": "enqueued" }),
        ));
        self.task
    }

    fn task(mut self) -> Self {
        let task = self.accepted();
        self.replies.push(ScriptedTransport::reply(
            200,
            json!({ "uid": task, "status": "succeeded" }),
        ));
        self
    }

    fn failed(mut self, code: &str) -> Self {
        let task = self.accepted();
        self.replies.push(ScriptedTransport::reply(
            200,
            json!({ "uid": task, "status": "failed", "error": { "code": code, "message": "no" } }),
        ));
        self
    }

    /// A swap accepted, then one read of the marker task per name: the
    /// index the marker reads as filed under, poll after poll.
    fn swap(mut self, reads: &[&str]) -> Self {
        self.accepted();
        for index in reads {
            self.replies.push(ScriptedTransport::reply(
                200,
                json!({ "uid": 0, "indexUid": index, "status": "succeeded" }),
            ));
        }
        self
    }

    pub(crate) fn client(self) -> (MeiliClient, Arc<ScriptedTransport>) {
        let transport = Arc::new(ScriptedTransport::new(self.replies));
        let key = ApiKey::new("import-key").unwrap();
        (MeiliClient::new(transport.clone(), key), transport)
    }
}

/// Every request but the task polls, as (method, path).
pub(crate) fn calls(transport: &ScriptedTransport) -> Vec<(Method, String)> {
    transport
        .sent()
        .into_iter()
        .filter(|r| !r.path.starts_with("/tasks/"))
        .map(|r| (r.method, r.path))
        .collect()
}

pub(crate) fn call(method: Method, path: &str) -> (Method, String) {
    (method, path.to_string())
}

/// The body of the only request with this method and path.
fn body(transport: &ScriptedTransport, method: Method, path: &str) -> Value {
    let mut found: Vec<Value> = transport
        .sent()
        .into_iter()
        .filter(|r| r.method == method && r.path == path)
        .filter_map(|r| r.body)
        .collect();
    assert_eq!(found.len(), 1, "{method:?} {path}: {found:?}");
    found.remove(0)
}

fn ids_of(documents: &Value) -> Vec<String> {
    documents
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap().to_string())
        .collect()
}

pub(crate) fn shop(products: &[(&str, u32)]) -> MemorySource {
    MemorySource::new(products.iter().map(|(i, n)| product(i, *n)).collect()).unwrap()
}

fn done<T: fmt::Debug>(outcome: Outcome<T>) -> T {
    match outcome {
        Outcome::Done(report) => report,
        other => panic!("not done: {other:?}"),
    }
}

#[tokio::test]
async fn a_quick_sync_end_to_end() {
    let source = shop(&[("A", 1), ("B", 2), ("C", 1)]);
    // What happened in the shop since the stored cursor `seq:0`.
    let mut edited = product_json("A", 1);
    edited["name"] = json!("Výrobek A, upravený");
    source.put(serde_json::from_value(edited).unwrap()).unwrap();
    source
        .set_stock(
            &id("B"),
            Stock::Available(Some(crate::contract::Quantity::new(1))),
        )
        .unwrap();
    source.remove(&id("C"));
    // X sold long ago, past the retention, and is listed again.
    source.put(product("X", 1)).unwrap();

    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .docs(vec![
            stock("A", 1),
            stock("B", 2),
            stock("C", 1),
            sold("X", EXPIRED),
            sold("Y", RECENT),
            sold("Z", EXPIRED),
        ])
        .task()
        .task()
        .task()
        .task()
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.quick(&source, now()).await.unwrap());

    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Post, PRODUCTS_READ),
            call(Method::Post, PRODUCTS),
            call(Method::Put, PRODUCTS),
            call(Method::Put, PRODUCTS),
            call(Method::Post, DELETE),
            call(Method::Post, STORE),
        ]
    );
    let state_read = body(&transport, Method::Post, PRODUCTS_READ);
    assert_eq!(state_read["fields"], json!(STATE_FIELDS));
    // X is written whole, and the expired deletion names Z only: X's old
    // record was past the retention, and a filter on `gone_at` would have
    // matched it too.
    assert_eq!(
        ids_of(&body(&transport, Method::Post, PRODUCTS)),
        ["A", "X"]
    );
    assert_eq!(body(&transport, Method::Post, DELETE), json!(["Z"]));
    let sent = transport.sent();
    let patches: Vec<&Value> = sent
        .iter()
        .filter(|r| r.method == Method::Put)
        .filter_map(|r| r.body.as_ref())
        .collect();
    assert_eq!(
        *patches[0],
        json!([{ "id": "C", "availability": "sold_out", "quantity": 0, "gone_at": NOW, "stock_checked_at": NOW, "updated_at": NOW }])
    );
    assert_eq!(
        *patches[1],
        json!([{ "id": "B", "availability": "in_stock", "quantity": 1, "gone_at": null, "stock_checked_at": NOW, "updated_at": NOW }])
    );
    let stored = body(&transport, Method::Post, STORE);
    assert_eq!(stored[0]["id"], "state");
    assert_eq!(stored[0]["cursor"], "seq:4");
    assert_eq!(stored[0]["last_quick"], NOW);
    assert_eq!(report.products, 2);
    assert_eq!(report.gone, 1);
    assert_eq!(report.stock, 1);
    assert_eq!(report.deleted, 1);
    assert_eq!(report.view, ViewOutcome::Partial);
    assert_eq!(report.cursor, CursorUse::Continued);
}

#[tokio::test]
async fn a_first_quick_sync_takes_a_cursor_and_applies_the_complete_view() {
    let source = shop(&[("A", 1), ("B", 3)]);
    let (client, transport) = Script::new()
        .docs(vec![])
        .docs(vec![stock("A", 1), stock("B", 1)])
        .task()
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.quick(&source, now()).await.unwrap());
    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Post, PRODUCTS_READ),
            call(Method::Put, PRODUCTS),
            call(Method::Post, STORE),
        ]
    );
    assert_eq!(
        body(&transport, Method::Put, PRODUCTS),
        json!([
            { "id": "A", "stock_checked_at": NOW },
            { "id": "B", "availability": "in_stock", "quantity": 3, "gone_at": null, "stock_checked_at": NOW, "updated_at": NOW },
        ])
    );
    assert_eq!(body(&transport, Method::Post, STORE)[0]["cursor"], "seq:0");
    assert_eq!(report.view, ViewOutcome::Complete);
    assert_eq!(report.cursor, CursorUse::Started);
}

#[tokio::test]
async fn a_refused_complete_view_still_moves_the_cursor() {
    let source = shop(&[("A", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![])
        .docs(vec![stock("A", 1), stock("B", 1), stock("C", 1)])
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.quick(&source, now()).await.unwrap());
    assert!(matches!(report.view, ViewOutcome::Refused(_)), "{report:?}");
    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Post, PRODUCTS_READ),
            call(Method::Post, STORE),
        ]
    );
    assert!(report.to_string().contains("refused"), "{report}");
}

#[tokio::test]
async fn a_refused_cursor_is_dropped_and_the_source_asked_again() {
    let source = shop(&[("A", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![state_doc("written-by-another-source")])
        .docs(vec![stock("A", 1)])
        .task()
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.quick(&source, now()).await.unwrap());
    assert_eq!(report.cursor, CursorUse::Dropped);
    assert_eq!(report.view, ViewOutcome::Complete);
    assert_eq!(body(&transport, Method::Post, STORE)[0]["cursor"], "seq:0");
}

#[tokio::test]
async fn a_source_that_cannot_say_what_changed_writes_nothing() {
    let source = shop(&[("A", 1)]).without_changes();
    let (client, transport) = Script::new().docs(vec![state_doc("seq:0")]).client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    assert_eq!(
        importer.quick(&source, now()).await.unwrap(),
        Outcome::NotSupported { what: "changes" }
    );
    assert_eq!(calls(&transport), [call(Method::Post, SYNC_READ)]);
}

#[tokio::test]
async fn a_failed_write_leaves_the_cursor_where_it_was() {
    let source = shop(&[("A", 1)]);
    source.put(product("A", 1)).unwrap();
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .docs(vec![stock("A", 1)])
        .failed("internal")
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let err = importer.quick(&source, now()).await.unwrap_err();
    assert!(matches!(err, DatastoreError::TaskFailed { .. }), "{err:?}");
    assert!(
        !calls(&transport).contains(&call(Method::Post, STORE)),
        "the state must not be written after a failed write"
    );
}

#[tokio::test]
async fn a_state_read_that_skips_a_document_fails_before_any_write() {
    let source = shop(&[("A", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .docs(vec![
            stock("A", 1),
            json!({ "id": "B", "availability": "lost" }),
        ])
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let err = importer.quick(&source, now()).await.unwrap_err();
    assert!(
        matches!(
            err,
            DatastoreError::Invalid {
                field: "index state",
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Post, PRODUCTS_READ)
        ]
    );
}

#[tokio::test]
async fn the_state_is_read_a_page_at_a_time_up_to_the_total() {
    let source = shop(&[("A", 1), ("B", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .reply(200, json!({ "results": [stock("A", 1)], "total": 2 }))
        .reply(200, json!({ "results": [stock("B", 1)], "total": 2 }))
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    done(importer.quick(&source, now()).await.unwrap());
    let offsets: Vec<Value> = transport
        .sent()
        .iter()
        .filter(|r| r.path == PRODUCTS_READ)
        .map(|r| r.body.as_ref().unwrap()["offset"].clone())
        .collect();
    assert_eq!(offsets, [json!(0), json!(1)]);
}

#[tokio::test]
async fn a_comparison_end_to_end() {
    // A's count changed, B left the shop, C (sold past the retention) is
    // listed again, D expired, E is unchanged, N is new.
    let source = shop(&[("A", 1), ("C", 1), ("E", 1), ("N", 2)]);
    let (client, transport) = Script::new()
        .docs(vec![])
        .docs(vec![
            stock("A", 2),
            stock("B", 1),
            sold("C", EXPIRED),
            sold("D", EXPIRED),
            stock("E", 1),
        ])
        .task()
        .task()
        .task()
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.compare(&source, now(), Force::No).await.unwrap());
    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Post, PRODUCTS_READ),
            call(Method::Post, PRODUCTS),
            call(Method::Put, PRODUCTS),
            call(Method::Post, DELETE),
            call(Method::Post, STORE),
        ]
    );
    assert_eq!(
        ids_of(&body(&transport, Method::Post, PRODUCTS)),
        ["C", "N"]
    );
    assert_eq!(
        body(&transport, Method::Put, PRODUCTS),
        json!([
            { "id": "A", "availability": "in_stock", "quantity": 1, "gone_at": null, "stock_checked_at": NOW, "updated_at": NOW },
            { "id": "B", "availability": "sold_out", "quantity": 0, "gone_at": NOW, "stock_checked_at": NOW, "updated_at": NOW },
            { "id": "E", "stock_checked_at": NOW },
        ])
    );
    assert_eq!(body(&transport, Method::Post, DELETE), json!(["D"]));
    assert_eq!(
        body(&transport, Method::Post, STORE)[0]["last_compare"],
        NOW
    );
    assert_eq!(
        report,
        CompareReport {
            fetched: 2,
            changed: 1,
            sold: 1,
            restamped: 1,
            deleted: 1,
        }
    );
}

#[tokio::test]
async fn a_refused_comparison_writes_nothing() {
    let source = shop(&[("A", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![])
        .docs(vec![
            stock("A", 1),
            stock("B", 1),
            stock("C", 1),
            sold("D", EXPIRED),
        ])
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    assert_eq!(
        importer.compare(&source, now(), Force::No).await.unwrap(),
        Outcome::Refused(Refusal::TooManySold {
            would_sell: 2,
            on_offer: 3
        })
    );
    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Post, PRODUCTS_READ)
        ]
    );
}

#[tokio::test]
async fn a_first_full_sync_end_to_end_deletes_a_leftover_next() {
    let source = shop(&[("A", 1), ("B", 2)]).with_page_size(1);
    let (client, transport) = Script::new()
        .docs(vec![])
        .task() // the leftover products_next is deleted
        .task() // products_next created
        .task() // its settings
        .docs(vec![product_json("O", 1)])
        .task() // the documents
        .swap(&["acme_products"]) // the swap, seen at once
        .task() // the old index deleted
        .task() // the state
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.full_sync(&source, now(), Force::No).await.unwrap());
    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Delete, "/indexes/acme_products_next"),
            call(Method::Post, "/indexes"),
            call(Method::Patch, "/indexes/acme_products_next/settings"),
            call(Method::Post, PRODUCTS_READ),
            call(Method::Post, "/indexes/acme_products_next/documents"),
            call(Method::Post, "/swap-indexes"),
            call(Method::Delete, "/indexes/acme_products_next"),
            call(Method::Post, STORE),
        ]
    );
    assert_eq!(
        body(&transport, Method::Post, "/indexes"),
        json!({ "uid": "acme_products_next", "primaryKey": "id" })
    );
    assert_eq!(
        body(
            &transport,
            Method::Patch,
            "/indexes/acme_products_next/settings"
        )["filterableAttributes"],
        json!(IndexSettings::PRODUCTS.filterable)
    );
    // The full read of the old index asks for every field.
    assert_eq!(
        body(&transport, Method::Post, PRODUCTS_READ).get("fields"),
        None
    );
    let written = body(
        &transport,
        Method::Post,
        "/indexes/acme_products_next/documents",
    );
    assert_eq!(ids_of(&written), ["A", "B", "O"]);
    assert_eq!(written[2]["availability"], "sold_out");
    assert_eq!(written[2]["gone_at"], NOW);
    assert_eq!(
        body(&transport, Method::Post, "/swap-indexes"),
        json!([{ "indexes": ["acme_products", "acme_products_next"] }])
    );
    let stored = body(&transport, Method::Post, STORE);
    assert_eq!(stored[0]["cursor"], "seq:0");
    assert_eq!(stored[0]["last_full"], NOW);
    assert_eq!(report.leftover, Leftover::Deleted);
    assert_eq!(report.cursor, CursorUse::Started);
    assert_eq!(report.counts.on_offer, 2);
    assert_eq!(report.counts.newly_sold, 1);
}

#[tokio::test]
async fn a_full_sync_with_no_leftover_and_a_source_without_changes() {
    let source = shop(&[("A", 1)]).without_changes();
    let (client, transport) = Script::new()
        .docs(vec![])
        .failed("index_not_found") // no products_next to delete
        .task()
        .task()
        .docs(vec![])
        .task()
        .swap(&["acme_products"]) // the swap, seen at once
        .task()
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.full_sync(&source, now(), Force::No).await.unwrap());
    assert_eq!(report.leftover, Leftover::NoneFound);
    assert_eq!(report.cursor, CursorUse::NotSupported);
    assert_eq!(
        body(&transport, Method::Post, STORE)[0]["cursor"],
        Value::Null
    );
}

#[tokio::test]
async fn a_full_sync_keeps_a_stored_cursor_and_records_the_skips() {
    let source = shop(&[("A", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:7")])
        .failed("index_not_found")
        .task()
        .task()
        .docs(vec![])
        .task()
        .swap(&["acme_products"]) // the swap, seen at once
        .task()
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.full_sync(&source, now(), Force::No).await.unwrap());
    assert_eq!(report.cursor, CursorUse::Kept);
    let stored = body(&transport, Method::Post, STORE);
    assert_eq!(stored[0]["cursor"], "seq:7");
    assert_eq!(stored[0]["skips"], json!({}));
}

#[tokio::test]
async fn a_full_sync_refused_by_the_guard_does_not_swap() {
    let source = shop(&[("A", 1)]);
    let old: Vec<Value> = ["A", "B", "C", "D"]
        .iter()
        .map(|i| product_json(i, 1))
        .collect();
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .failed("index_not_found")
        .task()
        .task()
        .docs(old)
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    assert_eq!(
        importer.full_sync(&source, now(), Force::No).await.unwrap(),
        Outcome::Refused(Refusal::TooFewOffered {
            offered: 1,
            on_offer: 4
        })
    );
    let calls = calls(&transport);
    assert!(
        !calls.contains(&call(Method::Post, "/swap-indexes")),
        "{calls:?}"
    );
    assert!(!calls.contains(&call(Method::Post, STORE)), "{calls:?}");
}

#[tokio::test]
async fn init_writes_two_variables_prints_neither_value_and_refuses_to_replace_one() {
    let dir = tempfile::tempdir().unwrap();
    let env_path = dir.path().join(ENV_FILE);
    std::fs::write(&env_path, "OTHER=1\n").unwrap();
    let search_env = EnvName::parse("t", "NS_DATASTORE_KEY").unwrap();
    let import_env = EnvName::parse("t", "NS_DATASTORE_IMPORT_KEY").unwrap();
    let (client, transport) = Script::new()
        .task()
        .task()
        .task()
        .task()
        .task()
        .reply(
            201,
            json!({ "uid": "u-search", "key": "search-secret-value" }),
        )
        .reply(
            201,
            json!({ "uid": "u-import", "key": "import-secret-value" }),
        )
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let secrets = Secrets::load(&env_path, |_| None).unwrap();
    let report = importer
        .init(&env_path, &secrets, &search_env, &import_env)
        .await
        .unwrap();

    let text = std::fs::read_to_string(&env_path).unwrap();
    assert_eq!(
        text,
        "OTHER=1\nNS_DATASTORE_KEY=search-secret-value\nNS_DATASTORE_IMPORT_KEY=import-secret-value\n"
    );
    let printed = report.to_string();
    assert!(printed.contains("NS_DATASTORE_KEY"), "{printed}");
    assert!(printed.contains("NS_DATASTORE_IMPORT_KEY"), "{printed}");
    assert!(!printed.contains("secret-value"), "{printed}");
    assert!(!format!("{report:?}").contains("secret-value"));

    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, "/indexes"),
            call(Method::Post, "/indexes"),
            call(Method::Post, "/indexes"),
            call(Method::Patch, "/indexes/acme_products/settings"),
            call(Method::Patch, "/indexes/acme_info/settings"),
            call(Method::Post, "/keys"),
            call(Method::Post, "/keys"),
        ]
    );
    let keys: Vec<Value> = transport
        .sent()
        .into_iter()
        .filter(|r| r.path == "/keys")
        .filter_map(|r| r.body)
        .collect();
    assert_eq!(keys[0]["actions"], json!(["search"]));
    assert_eq!(keys[0]["indexes"], json!(["acme_products", "acme_info"]));
    assert_eq!(
        keys[1]["actions"],
        json!([
            "documents.*",
            "indexes.*",
            "settings.*",
            "indexes.swap",
            "tasks.*"
        ])
    );
    // Exact names only: never `acme*`, which would reach a company called
    // `acme2`, and not `acme_*` either, which would reach `acme_2`.
    assert_eq!(
        keys[1]["indexes"],
        json!([
            "acme_products",
            "acme_products_next",
            "acme_info",
            "acme_info_next",
            "acme_sync"
        ])
    );

    // Again: both variables are there now, and nothing is sent.
    let (client, transport) = Script::new().client();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let secrets = Secrets::load(&env_path, |_| None).unwrap();
    let err = importer
        .init(&env_path, &secrets, &search_env, &import_env)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("NS_DATASTORE_KEY"), "{err}");
    assert!(!err.contains("secret-value"), "{err}");
    assert!(transport.sent().is_empty());
    assert_eq!(std::fs::read_to_string(&env_path).unwrap(), text);
}

#[tokio::test]
async fn init_refuses_a_variable_set_in_the_environment_and_keeps_existing_indexes() {
    let dir = tempfile::tempdir().unwrap();
    let env_path = dir.path().join(ENV_FILE);
    let search_env = EnvName::parse("t", "NS_DATASTORE_KEY").unwrap();
    let import_env = EnvName::parse("t", "NS_DATASTORE_IMPORT_KEY").unwrap();
    let names = names();
    let (client, transport) = Script::new().client();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let secrets = Secrets::load(&env_path, |name| {
        (name == "NS_DATASTORE_IMPORT_KEY").then(|| "exported".to_string())
    })
    .unwrap();
    assert!(importer
        .init(&env_path, &secrets, &search_env, &import_env)
        .await
        .is_err());
    assert!(transport.sent().is_empty());
    assert!(!env_path.exists());

    // An index that is there already is no error.
    let (client, _) = Script::new()
        .failed("index_already_exists")
        .failed("index_already_exists")
        .failed("index_already_exists")
        .task()
        .task()
        .reply(201, json!({ "uid": "u1", "key": "k1" }))
        .reply(201, json!({ "uid": "u2", "key": "k2" }))
        .client();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let secrets = Secrets::load(&env_path, |_| None).unwrap();
    importer
        .init(&env_path, &secrets, &search_env, &import_env)
        .await
        .unwrap();
}

#[tokio::test]
async fn status_counts_by_availability_and_shows_the_last_runs() {
    let mut state = state_doc("seq:3");
    state["skips"] = json!({ "no_category": 5 });
    state["last_quick"] = json!(NOW);
    let (client, transport) = Script::new()
        .reply(200, json!({ "results": [], "total": 5180 }))
        .reply(200, json!({ "results": [], "total": 2 }))
        .reply(200, json!({ "results": [], "total": 40 }))
        .reply(200, json!({ "results": [], "total": 0 }))
        .docs(vec![state])
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = importer.status().await.unwrap();
    assert_eq!(
        (
            report.in_stock,
            report.on_order,
            report.sold_out,
            report.unknown
        ),
        (5180, 2, 40, 0)
    );
    let filters: Vec<Value> = transport
        .sent()
        .iter()
        .filter(|r| r.path == PRODUCTS_READ)
        .map(|r| r.body.as_ref().unwrap()["filter"].clone())
        .collect();
    assert_eq!(filters[0], json!(["availability = \"in_stock\""]));
    let text = report.to_string();
    assert!(text.contains("no_category 5"), "{text}");
    assert!(
        text.contains(&format!("last quick sync: at {NOW}")),
        "{text}"
    );
    assert!(text.contains("last full sync: never"), "{text}");
}

#[tokio::test]
async fn sync_info_replaces_the_info_index_through_a_swap() {
    let doc = crate::info::parse_info(
        "doruceni",
        "---\nkind: faq\ntitle: Doručení\n---\nDo dvou dnů.",
        now(),
    )
    .unwrap();
    let (client, transport) = Script::new()
        .reply(404, json!({ "code": "index_not_found", "message": "no" }))
        .task()
        .task()
        .task()
        .swap(&["acme_info"])
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let report = done(importer.sync_info(&[doc]).await.unwrap());
    assert_eq!(report.leftover, Leftover::NoneFound);
    assert_eq!(
        calls(&transport),
        [
            call(Method::Delete, "/indexes/acme_info_next"),
            call(Method::Post, "/indexes"),
            call(Method::Patch, "/indexes/acme_info_next/settings"),
            call(Method::Post, "/indexes/acme_info_next/documents"),
            call(Method::Post, "/swap-indexes"),
            call(Method::Delete, "/indexes/acme_info_next"),
        ]
    );
    let written = body(
        &transport,
        Method::Post,
        "/indexes/acme_info_next/documents",
    );
    assert_eq!(written[0]["kind"], "faq");

    let (client, transport) = Script::new().client();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    assert_eq!(
        importer.sync_info(&[]).await.unwrap(),
        Outcome::Refused(Refusal::NothingOffered)
    );
    assert!(transport.sent().is_empty());
}

#[test]
fn the_state_document_reads_back_what_was_written() {
    let state = SyncState {
        cursor: Some(SourceCursor::new("seq:1").unwrap()),
        skipped_ids: vec![id("9")],
        skips: BTreeMap::from([("unreadable".to_string(), 1)]),
        last_quick: Some(now()),
        last_compare: None,
        last_full: Some(now()),
    };
    let doc = serde_json::to_value(StateDoc {
        id: STATE_ID.into(),
        state: state.clone(),
    })
    .unwrap();
    let back: StateDoc = serde_json::from_value(doc).unwrap();
    assert_eq!(back.state, state);
    assert_eq!(Availability::SoldOut, Availability::SoldOut);
}

/// A source whose export answers with empty pages, and nothing by id, while
/// its listing still works: the failure the swap guard is for.
struct EmptyExport(MemorySource);

#[async_trait::async_trait]
impl crate::shop::StockCheck for EmptyExport {
    async fn stock_for(
        &self,
        ids: &[ProductId],
    ) -> Result<Vec<crate::shop::StockLevel>, DatastoreError> {
        self.0.stock_for(ids).await
    }
}

#[async_trait::async_trait]
impl ShopSource for EmptyExport {
    async fn products_page(
        &self,
        _after: Option<&crate::shop::PageToken>,
        _now: UnixSeconds,
    ) -> Result<crate::shop::ProductPage, DatastoreError> {
        Ok(crate::shop::ProductPage {
            products: Vec::new(),
            skipped: Vec::new(),
            next: None,
        })
    }

    async fn products(
        &self,
        _ids: &[ProductId],
        _now: UnixSeconds,
    ) -> Result<crate::shop::ProductPage, DatastoreError> {
        self.products_page(None, now()).await
    }

    async fn on_offer(&self) -> Result<Vec<crate::shop::StockLevel>, DatastoreError> {
        self.0.on_offer().await
    }

    async fn changes(
        &self,
        cursor: Option<&SourceCursor>,
        now: UnixSeconds,
    ) -> Result<crate::shop::Changes, DatastoreError> {
        self.0.changes(cursor, now).await
    }
}

/// The merged count would be 2 on offer against 2 (both old records carried
/// over for the ids the export missed); the source itself offered none.
#[tokio::test]
async fn an_empty_export_is_refused_at_the_swap_although_old_records_are_carried() {
    let source = EmptyExport(shop(&[("A", 1), ("B", 1)]));
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .failed("index_not_found")
        .task()
        .task()
        .docs(vec![product_json("A", 1), product_json("B", 1)])
        .task()
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    assert_eq!(
        importer.full_sync(&source, now(), Force::No).await.unwrap(),
        Outcome::Refused(Refusal::NothingOffered)
    );
    let calls = calls(&transport);
    assert!(
        !calls.contains(&call(Method::Post, "/swap-indexes")),
        "{calls:?}"
    );
    assert!(!calls.iter().any(|(_, p)| p == STORE), "{calls:?}");
    assert!(
        !calls.contains(&call(Method::Delete, "/indexes/acme_products")),
        "the old index stays: {calls:?}"
    );
}

/// The full sync's read of the old index's whole records fails on a record
/// that does not read, before anything is written to the new index.
#[tokio::test]
async fn a_full_sync_fails_on_an_unreadable_old_record() {
    let source = shop(&[("A", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .failed("index_not_found")
        .task()
        .task()
        .docs(vec![
            product_json("A", 1),
            json!({ "id": "B", "name": "half a record" }),
        ])
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let err = importer
        .full_sync(&source, now(), Force::No)
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            DatastoreError::Invalid {
                field: "index state",
                ..
            }
        ),
        "{err:?}"
    );
    let calls = calls(&transport);
    assert!(
        !calls.contains(&call(Method::Post, "/indexes/acme_products_next/documents")),
        "{calls:?}"
    );
}

/// A first full sync of one item, with `marker` scripting the swap's `202`
/// (task 5) and the marker reads after it. Tasks 1 to 4 are the leftover's
/// deletion, the creation, the settings (the marker) and the documents; 6
/// and 7, the deletion of `_next` and the state, are scripted too, for a run
/// that gets that far.
async fn full_sync_seeing(
    marker: Script,
    wait: Duration,
) -> (
    Result<Outcome<FullReport>, DatastoreError>,
    Arc<ScriptedTransport>,
) {
    let source = shop(&[("A", 1)]);
    let mut replies = Script::new()
        .docs(vec![])
        .failed("index_not_found")
        .task()
        .task()
        .docs(vec![])
        .task()
        .replies;
    replies.extend(marker.task().task().replies);
    let (client, transport) = Script { replies, task: 0 }.client();
    let names = names();
    let mut importer = Importer::new(&client, &names, KeepSold::days(7));
    importer.swap_wait = wait;
    let result = importer.full_sync(&source, now(), Force::No).await;
    (result, transport)
}

/// The paths of the task reads, in order.
fn task_reads(transport: &ScriptedTransport) -> Vec<String> {
    transport
        .sent()
        .into_iter()
        .filter(|r| r.method == Method::Get && r.path.starts_with("/tasks/"))
        .map(|r| r.path)
        .collect()
}

/// Every request after the swap, as (method, path), task reads included.
fn after_swap(transport: &ScriptedTransport) -> Vec<(Method, String)> {
    transport
        .sent()
        .into_iter()
        .skip_while(|r| r.path != "/swap-indexes")
        .skip(1)
        .map(|r| (r.method, r.path))
        .collect()
}

#[tokio::test]
async fn a_full_sync_sees_its_swap_through_the_settings_task_and_never_reads_the_swap_task() {
    let mut marker = Script::new();
    marker.task = 4;
    let (result, transport) =
        full_sync_seeing(marker.swap(&["acme_products"]), Duration::from_secs(5)).await;
    done(result.unwrap());
    let reads = task_reads(&transport);
    assert!(!reads.contains(&"/tasks/5".to_string()), "{reads:?}");
    assert_eq!(
        after_swap(&transport),
        [
            call(Method::Get, "/tasks/3"),
            call(Method::Delete, "/indexes/acme_products_next"),
            call(Method::Get, "/tasks/6"),
            call(Method::Post, STORE),
            call(Method::Get, "/tasks/7"),
        ]
    );
    assert_eq!(body(&transport, Method::Post, STORE)[0]["last_full"], NOW);
}

#[tokio::test]
async fn a_full_sync_whose_swap_shows_on_a_later_poll_still_finishes() {
    let mut marker = Script::new();
    marker.task = 4;
    let (result, transport) = full_sync_seeing(
        marker.swap(&["acme_products_next", "acme_products_next", "acme_products"]),
        Duration::from_secs(5),
    )
    .await;
    done(result.unwrap());
    let after = after_swap(&transport);
    assert_eq!(
        after[..4],
        [
            call(Method::Get, "/tasks/3"),
            call(Method::Get, "/tasks/3"),
            call(Method::Get, "/tasks/3"),
            call(Method::Delete, "/indexes/acme_products_next"),
        ]
    );
    assert!(after.contains(&call(Method::Post, STORE)), "{after:?}");
}

#[tokio::test]
async fn a_full_sync_whose_swap_is_not_seen_in_time_deletes_nothing_and_stores_nothing() {
    let mut marker = Script::new();
    marker.task = 4;
    let (result, transport) =
        full_sync_seeing(marker.swap(&["acme_products_next"]), Duration::ZERO).await;
    assert_eq!(
        result,
        Err(DatastoreError::SwapUnconfirmed {
            task: 5,
            index: "acme_products".into()
        })
    );
    assert_eq!(after_swap(&transport), [call(Method::Get, "/tasks/3")]);
    let calls = calls(&transport);
    assert!(!calls.contains(&call(Method::Post, STORE)), "{calls:?}");
}

#[tokio::test]
async fn a_full_sync_whose_marker_does_not_read_deletes_nothing_and_stores_nothing() {
    let failures = [
        Script::new().reply(404, json!({ "code": "task_not_found", "message": "no" })),
        Script::new().reply(200, json!({ "uid": 3, "status": "succeeded" })),
        Script::new().reply(200, json!({ "uid": 3, "indexUid": "acme_info" })),
    ];
    for marker in failures {
        let mut swap = Script::new();
        swap.task = 4;
        swap.accepted();
        swap.replies.extend(marker.replies);
        let (result, transport) = full_sync_seeing(swap, Duration::from_secs(5)).await;
        assert!(
            matches!(
                result,
                Err(DatastoreError::Rejected { status: 404, .. })
                    | Err(DatastoreError::Unavailable { .. })
            ),
            "{result:?}"
        );
        assert_eq!(after_swap(&transport), [call(Method::Get, "/tasks/3")]);
    }
}

/// `sync_info` of one document, with the swap answered `202` and then the
/// marker reads in `reads`: tasks 1 to 3 are the creation, the settings (the
/// marker) and the documents; 4 is the swap and 5 the deletion of `_next`.
async fn sync_info_seeing(
    reads: &[&str],
    wait: Duration,
) -> (
    Result<Outcome<InfoReport>, DatastoreError>,
    Arc<ScriptedTransport>,
) {
    let doc = crate::info::parse_info(
        "doruceni",
        "---\nkind: faq\ntitle: Doručení\n---\nDo dvou dnů.",
        now(),
    )
    .unwrap();
    let (client, transport) = Script::new()
        .reply(404, json!({ "code": "index_not_found", "message": "no" }))
        .task()
        .task()
        .task()
        .swap(reads)
        .task()
        .client();
    let names = names();
    let mut importer = Importer::new(&client, &names, KeepSold::days(7));
    importer.swap_wait = wait;
    let result = importer.sync_info(&[doc]).await;
    (result, transport)
}

#[tokio::test]
async fn sync_info_sees_its_swap_through_the_settings_task_on_a_later_poll() {
    let (result, transport) =
        sync_info_seeing(&["acme_info_next", "acme_info"], Duration::from_secs(5)).await;
    assert_eq!(done(result.unwrap()).written, 1);
    assert!(!task_reads(&transport).contains(&"/tasks/4".to_string()));
    assert_eq!(
        after_swap(&transport),
        [
            call(Method::Get, "/tasks/2"),
            call(Method::Get, "/tasks/2"),
            call(Method::Delete, "/indexes/acme_info_next"),
            call(Method::Get, "/tasks/5"),
        ]
    );
}

#[tokio::test]
async fn sync_info_whose_swap_is_not_seen_in_time_deletes_nothing() {
    let (result, transport) = sync_info_seeing(&["acme_info_next"], Duration::ZERO).await;
    assert_eq!(
        result,
        Err(DatastoreError::SwapUnconfirmed {
            task: 4,
            index: "acme_info".into()
        })
    );
    assert_eq!(after_swap(&transport), [call(Method::Get, "/tasks/2")]);
}

fn already_exists(result: &Result<impl fmt::Debug, DatastoreError>) -> bool {
    matches!(result, Err(DatastoreError::TaskFailed { code, .. }) if code == "index_already_exists")
}

/// `_products_next` deleted and then found to exist again: another writer
/// builds in it. The run stops there: no settings, no documents, no swap.
#[tokio::test]
async fn a_full_sync_whose_next_exists_right_after_its_deletion_fails_before_writing() {
    let source = shop(&[("A", 1)]);
    let (client, transport) = Script::new()
        .docs(vec![state_doc("seq:0")])
        .task() // the leftover products_next is deleted
        .failed("index_already_exists") // and is there again
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let result = importer.full_sync(&source, now(), Force::No).await;
    assert!(already_exists(&result), "{result:?}");
    assert_eq!(
        calls(&transport),
        [
            call(Method::Post, SYNC_READ),
            call(Method::Delete, "/indexes/acme_products_next"),
            call(Method::Post, "/indexes"),
        ]
    );
}

#[tokio::test]
async fn sync_info_whose_next_exists_right_after_its_deletion_fails_before_writing() {
    let doc = crate::info::parse_info(
        "doruceni",
        "---\nkind: faq\ntitle: Doručení\n---\nDo dvou dnů.",
        now(),
    )
    .unwrap();
    let (client, transport) = Script::new()
        .task() // the leftover info_next is deleted
        .failed("index_already_exists") // and is there again
        .client();
    let names = names();
    let importer = Importer::new(&client, &names, KeepSold::days(7));
    let result = importer.sync_info(&[doc]).await;
    assert!(already_exists(&result), "{result:?}");
    assert_eq!(
        calls(&transport),
        [
            call(Method::Delete, "/indexes/acme_info_next"),
            call(Method::Post, "/indexes"),
        ]
    );
}
