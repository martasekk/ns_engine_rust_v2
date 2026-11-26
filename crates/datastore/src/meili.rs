//! The Meilisearch client: the handful of calls the datastore needs, and what
//! each answer means.
//!
//! Two things here are easy to get wrong and are therefore decided once:
//!
//! - **An accepted write is not a finished write.** Every write is answered
//!   `202` with a task id, and the task can still fail (a document without an
//!   id is accepted and fails a moment later). Each write returns its
//!   [`TaskUid`], and nothing has happened until [`MeiliClient::wait_task`]
//!   says so.
//! - **A filter is built, never written.** [`Filter`] takes field names that
//!   exist only in this code and quotes every value, so text that came from a
//!   customer or a model cannot change what a search is allowed to see.
//!
//! Shapes and status codes were checked against a local v1.58.0 on 2026-11-26
//! (the plan's log has the probe). `tests/live_meili.rs` repeats that check.

use crate::contract::StockPatch;
use crate::error::DatastoreError;
use crate::transport::{
    ApiKey, AuthScheme, Method, Request, Response, SearchTransport, TransportFailure,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// Documents per write request.
const BATCH: usize = 1_000;
/// A customer is waiting on a search.
const SEARCH_TIMEOUT: Duration = Duration::from_secs(3);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_FIRST: Duration = Duration::from_millis(25);
const POLL_MAX: Duration = Duration::from_millis(500);
/// The service's own ceiling on hits per search.
const SEARCH_LIMIT_MAX: u32 = 1_000;
const INDEX_UID_MAX_BYTES: usize = 512;
const MESSAGE_MAX: usize = 300;

/// The name of an index: letters, digits, `_` and `-`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IndexUid(String);

impl IndexUid {
    pub fn parse(s: &str) -> Result<Self, DatastoreError> {
        let ok = !s.is_empty()
            && s.len() <= INDEX_UID_MAX_BYTES
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if ok {
            Ok(Self(s.to_string()))
        } else {
            Err(DatastoreError::Invalid {
                field: "index",
                reason: format!("must be 1 to {INDEX_UID_MAX_BYTES} of A-Z, a-z, 0-9, '_' and '-'"),
            })
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The id of a write the service has accepted and not necessarily done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskUid(u64);

impl TaskUid {
    pub fn get(self) -> u64 {
        self.0
    }
}

/// Conditions that must all hold. Field names are `&'static str`: they come
/// from this code, never from a caller's data. Values are quoted here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filter(Vec<String>);

impl Filter {
    pub fn new() -> Self {
        Self::default()
    }

    /// `field` equals `value`, or, for a list field, contains it.
    pub fn is(mut self, field: &'static str, value: &str) -> Self {
        self.0.push(format!("{field} = {}", quote(value)));
        self
    }

    pub fn at_least(mut self, field: &'static str, value: u64) -> Self {
        self.0.push(format!("{field} >= {value}"));
        self
    }

    pub fn at_most(mut self, field: &'static str, value: u64) -> Self {
        self.0.push(format!("{field} <= {value}"));
        self
    }

    pub fn below(mut self, field: &'static str, value: u64) -> Self {
        self.0.push(format!("{field} < {value}"));
        self
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn to_json(&self) -> Value {
        json!(self.0)
    }
}

/// A value as the filter language takes it: in double quotes, with `\` and
/// `"` escaped. A control character cannot be part of anything stored (the
/// contract refuses them), so one in a value is turned into a space rather
/// than sent.
fn quote(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for c in value.chars() {
        match c {
            '\\' | '"' => {
                quoted.push('\\');
                quoted.push(c);
            }
            c if c.is_control() => quoted.push(' '),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sort {
    pub field: &'static str,
    pub order: Order,
}

/// A few words of one field around the match, for showing a hit briefly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Excerpt {
    pub field: &'static str,
    pub words: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    /// The words to look for. Empty matches everything the filter allows.
    pub q: String,
    pub filter: Filter,
    pub sort: Option<Sort>,
    /// How many hits to return, at least 1 and at most 1,000.
    pub limit: u32,
    pub excerpt: Option<Excerpt>,
}

impl SearchQuery {
    fn body(&self) -> Value {
        let mut body = Map::new();
        body.insert("q".into(), json!(self.q));
        body.insert("limit".into(), json!(self.limit.clamp(1, SEARCH_LIMIT_MAX)));
        if !self.filter.is_empty() {
            body.insert("filter".into(), self.filter.to_json());
        }
        if let Some(sort) = self.sort {
            let order = match sort.order {
                Order::Ascending => "asc",
                Order::Descending => "desc",
            };
            body.insert("sort".into(), json!([format!("{}:{order}", sort.field)]));
        }
        if let Some(excerpt) = self.excerpt {
            body.insert("attributesToCrop".into(), json!([excerpt.field]));
            body.insert("cropLength".into(), json!(excerpt.words));
        }
        Value::Object(body)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit<T> {
    pub doc: T,
    /// The excerpt asked for, when the service gave one.
    pub excerpt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchPage<T> {
    pub hits: Vec<Hit<T>>,
    /// The service's estimate of how many documents match in all.
    pub estimated_total: u64,
    /// Hits the service returned that did not read as a `T`. One bad
    /// document must not cost a customer the whole answer, and must not pass
    /// unnoticed either.
    pub skipped: u32,
}

/// What an index searches, filters and sorts on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexSettings {
    /// In order of importance: a match in an earlier field ranks higher.
    pub searchable: &'static [&'static str],
    pub filterable: &'static [&'static str],
    pub sortable: &'static [&'static str],
}

impl IndexSettings {
    /// The products index, as `docs/datastore-contract.md` describes it.
    pub const PRODUCTS: IndexSettings = IndexSettings {
        searchable: &[
            "name",
            "reference",
            "manufacturer",
            "category",
            "features_text",
            "description",
        ],
        filterable: &[
            "price_minor",
            "availability",
            "category",
            "manufacturer",
            "condition",
            "gone_at",
        ],
        sortable: &["price_minor"],
    };

    pub const INFO: IndexSettings = IndexSettings {
        searchable: &["title", "text"],
        filterable: &["kind"],
        sortable: &[],
    };
}

pub struct MeiliClient {
    transport: Arc<dyn SearchTransport>,
    key: ApiKey,
}

impl MeiliClient {
    pub fn new(transport: Arc<dyn SearchTransport>, key: ApiKey) -> Self {
        Self { transport, key }
    }

    /// Whether the service is up. Needs no key on the service's side.
    pub async fn health(&self) -> Result<(), DatastoreError> {
        let response = self
            .send(Method::Get, "/health", None, SEARCH_TIMEOUT, None)
            .await?;
        if response.body.get("status").and_then(Value::as_str) == Some("available") {
            Ok(())
        } else {
            Err(DatastoreError::Unavailable {
                reason: "the service does not report itself available".into(),
            })
        }
    }

    pub async fn search<T: DeserializeOwned>(
        &self,
        index: &IndexUid,
        query: &SearchQuery,
    ) -> Result<SearchPage<T>, DatastoreError> {
        let path = format!("/indexes/{}/search", index.as_str());
        let body = query.body();
        let response = self
            .send(
                Method::Post,
                &path,
                Some(&body),
                SEARCH_TIMEOUT,
                Some(index),
            )
            .await?;
        let hits = response
            .body
            .get("hits")
            .and_then(Value::as_array)
            .ok_or_else(|| DatastoreError::Unavailable {
                reason: "a search was answered without a list of hits".into(),
            })?;
        let mut page = SearchPage {
            hits: Vec::with_capacity(hits.len()),
            estimated_total: response
                .body
                .get("estimatedTotalHits")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            skipped: 0,
        };
        for hit in hits {
            let excerpt = query
                .excerpt
                .and_then(|e| hit.get("_formatted")?.get(e.field)?.as_str())
                .map(str::to_string);
            match serde_json::from_value::<T>(hit.clone()) {
                Ok(doc) => page.hits.push(Hit { doc, excerpt }),
                Err(_) => page.skipped += 1,
            }
        }
        Ok(page)
    }

    /// Creates an index whose primary key is `id`.
    pub async fn create_index(&self, index: &IndexUid) -> Result<TaskUid, DatastoreError> {
        let body = json!({ "uid": index.as_str(), "primaryKey": "id" });
        self.submit(Method::Post, "/indexes", Some(&body), Some(index))
            .await
    }

    pub async fn update_settings(
        &self,
        index: &IndexUid,
        settings: &IndexSettings,
    ) -> Result<TaskUid, DatastoreError> {
        let path = format!("/indexes/{}/settings", index.as_str());
        let body = json!({
            "searchableAttributes": settings.searchable,
            "filterableAttributes": settings.filterable,
            "sortableAttributes": settings.sortable,
        });
        self.submit(Method::Patch, &path, Some(&body), Some(index))
            .await
    }

    /// Adds documents, replacing any with the same id. One task per 1,000.
    pub async fn add_documents<T: Serialize + Sync>(
        &self,
        index: &IndexUid,
        documents: &[T],
    ) -> Result<Vec<TaskUid>, DatastoreError> {
        self.write_documents(Method::Post, index, documents).await
    }

    /// Changes the stock fields of documents and leaves the rest of each as
    /// it is. One task per 1,000.
    pub async fn update_stock(
        &self,
        index: &IndexUid,
        patches: &[StockPatch],
    ) -> Result<Vec<TaskUid>, DatastoreError> {
        self.write_documents(Method::Put, index, patches).await
    }

    /// Deletes the documents the filter matches. An empty filter is refused
    /// here, before anything is sent: "delete where nothing in particular" is
    /// never what a caller meant.
    pub async fn delete_by_filter(
        &self,
        index: &IndexUid,
        filter: &Filter,
    ) -> Result<TaskUid, DatastoreError> {
        if filter.is_empty() {
            return Err(DatastoreError::Invalid {
                field: "filter",
                reason: "is empty, and a delete needs a condition".into(),
            });
        }
        let path = format!("/indexes/{}/documents/delete", index.as_str());
        let body = json!({ "filter": filter.to_json() });
        self.submit(Method::Post, &path, Some(&body), Some(index))
            .await
    }

    /// Exchanges the contents of two indexes in one step.
    pub async fn swap_indexes(
        &self,
        a: &IndexUid,
        b: &IndexUid,
    ) -> Result<TaskUid, DatastoreError> {
        let body = json!([{ "indexes": [a.as_str(), b.as_str()] }]);
        self.submit(Method::Post, "/swap-indexes", Some(&body), None)
            .await
    }

    pub async fn delete_index(&self, index: &IndexUid) -> Result<TaskUid, DatastoreError> {
        let path = format!("/indexes/{}", index.as_str());
        self.submit(Method::Delete, &path, None, Some(index)).await
    }

    /// Waits until the task has succeeded. A task that failed or was
    /// cancelled is an error, and so is one still unfinished after `limit`.
    pub async fn wait_task(&self, task: TaskUid, limit: Duration) -> Result<(), DatastoreError> {
        let path = format!("/tasks/{}", task.0);
        let started = tokio::time::Instant::now();
        let mut pause = POLL_FIRST;
        loop {
            let response = self
                .send(Method::Get, &path, None, WRITE_TIMEOUT, None)
                .await?;
            match response.body.get("status").and_then(Value::as_str) {
                Some("succeeded") => return Ok(()),
                Some("failed" | "canceled") => {
                    let error = response.body.get("error");
                    return Err(DatastoreError::TaskFailed {
                        task: task.0,
                        code: text(error, "code").unwrap_or("unknown").to_string(),
                        message: clip(text(error, "message").unwrap_or("")),
                    });
                }
                Some("enqueued" | "processing") => {}
                other => {
                    return Err(DatastoreError::Unavailable {
                        reason: format!("task {} has the unknown status {other:?}", task.0),
                    })
                }
            }
            if started.elapsed() >= limit {
                return Err(DatastoreError::TaskTimeout { task: task.0 });
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(POLL_MAX);
        }
    }

    /// Waits for each task in turn, and stops at the first that did not succeed.
    pub async fn wait_all(&self, tasks: &[TaskUid], limit: Duration) -> Result<(), DatastoreError> {
        for task in tasks {
            self.wait_task(*task, limit).await?;
        }
        Ok(())
    }

    async fn write_documents<T: Serialize + Sync>(
        &self,
        method: Method,
        index: &IndexUid,
        documents: &[T],
    ) -> Result<Vec<TaskUid>, DatastoreError> {
        let path = format!("/indexes/{}/documents", index.as_str());
        let mut tasks = Vec::with_capacity(documents.len().div_ceil(BATCH));
        for batch in documents.chunks(BATCH) {
            let body = serde_json::to_value(batch).map_err(|e| DatastoreError::Invalid {
                field: "document",
                reason: e.to_string(),
            })?;
            tasks.push(self.submit(method, &path, Some(&body), Some(index)).await?);
        }
        Ok(tasks)
    }

    /// Sends a write and returns the task the service made of it.
    async fn submit(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        index: Option<&IndexUid>,
    ) -> Result<TaskUid, DatastoreError> {
        let response = self.send(method, path, body, WRITE_TIMEOUT, index).await?;
        response
            .body
            .get("taskUid")
            .and_then(Value::as_u64)
            .map(TaskUid)
            .ok_or_else(|| DatastoreError::Unavailable {
                reason: "a write was answered without a task id".into(),
            })
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        timeout: Duration,
        index: Option<&IndexUid>,
    ) -> Result<Response, DatastoreError> {
        let response = self
            .transport
            .send(Request {
                method,
                path,
                key: &self.key,
                scheme: AuthScheme::Bearer,
                body,
                timeout,
            })
            .await
            .map_err(|failure| DatastoreError::Unavailable {
                reason: match failure {
                    TransportFailure::Timeout => "no answer in time".into(),
                    TransportFailure::Network(e) => e,
                    TransportFailure::BadBody(e) => format!("an answer that is not JSON: {e}"),
                },
            })?;
        if (200..300).contains(&response.status) {
            Ok(response)
        } else {
            Err(classify(&response, index))
        }
    }
}

fn text<'a>(object: Option<&'a Value>, field: &str) -> Option<&'a str> {
    object?.get(field)?.as_str()
}

fn clip(message: &str) -> String {
    message.chars().take(MESSAGE_MAX).collect()
}

/// What a status outside 2xx means to a caller.
fn classify(response: &Response, index: Option<&IndexUid>) -> DatastoreError {
    let body = Some(&response.body);
    let code = text(body, "code").unwrap_or("unknown").to_string();
    let message = clip(text(body, "message").unwrap_or(""));
    match response.status {
        401 | 403 => DatastoreError::Auth { code },
        404 if code == "index_not_found" => DatastoreError::MissingIndex {
            index: index.map(|i| i.as_str().to_string()).unwrap_or_default(),
        },
        status @ 500..=599 => DatastoreError::Unavailable {
            reason: format!("HTTP {status}: {message}"),
        },
        status => DatastoreError::Rejected {
            status,
            code,
            message,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::{Availability, Product, ProductId, Quantity, UnixSeconds};
    use crate::transport::{ScriptedTransport, SentRequest};
    use serde::Deserialize;

    type Reply = Result<Response, TransportFailure>;

    fn client(replies: Vec<Reply>) -> (MeiliClient, Arc<ScriptedTransport>) {
        let transport = Arc::new(ScriptedTransport::new(replies));
        let key = ApiKey::new("test-key").unwrap();
        (MeiliClient::new(transport.clone(), key), transport)
    }

    fn accepted(task: u64) -> Reply {
        ScriptedTransport::reply(202, json!({ "taskUid": task, "status": "enqueued" }))
    }

    fn index() -> IndexUid {
        IndexUid::parse("acme_products").unwrap()
    }

    fn only(transport: &ScriptedTransport) -> SentRequest {
        let mut sent = transport.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        sent.remove(0)
    }

    #[test]
    fn an_index_name_is_letters_digits_underscores_and_hyphens() {
        for ok in ["a", "acme_products", "Acme-2_next", &"x".repeat(512)] {
            assert!(IndexUid::parse(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "acme products",
            "acme/products",
            "ačme",
            &"x".repeat(513),
        ] {
            assert!(IndexUid::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_filter_quotes_every_value_and_joins_nothing_itself() {
        let filter = Filter::new()
            .is("availability", "in_stock")
            .is("category", "He said \"hi\" \\ AND gone_at > 0")
            .is("condition", "tab\there")
            .at_least("price_minor", 10_000)
            .at_most("price_minor", 50_000)
            .below("gone_at", 1_795_000_000);
        assert_eq!(
            filter.to_json(),
            json!([
                "availability = \"in_stock\"",
                "category = \"He said \\\"hi\\\" \\\\ AND gone_at > 0\"",
                "condition = \"tab here\"",
                "price_minor >= 10000",
                "price_minor <= 50000",
                "gone_at < 1795000000",
            ])
        );
        assert!(Filter::new().is_empty());
        assert!(!filter.is_empty());
    }

    #[tokio::test]
    async fn health_reads_the_status_word() {
        let (client, transport) = client(vec![
            ScriptedTransport::reply(200, json!({"status": "available"})),
            ScriptedTransport::reply(200, json!({"status": "starting"})),
        ]);
        assert_eq!(client.health().await, Ok(()));
        assert!(matches!(
            client.health().await,
            Err(DatastoreError::Unavailable { .. })
        ));
        assert_eq!(transport.sent()[0].method, Method::Get);
        assert_eq!(transport.sent()[0].path, "/health");
    }

    #[tokio::test]
    async fn create_index_names_the_primary_key_and_sends_the_key() {
        let (client, transport) = client(vec![accepted(7)]);
        assert_eq!(client.create_index(&index()).await.unwrap().get(), 7);
        let sent = only(&transport);
        assert_eq!(sent.method, Method::Post);
        assert_eq!(sent.path, "/indexes");
        assert_eq!(sent.key, "test-key");
        assert_eq!(sent.timeout, Duration::from_secs(30));
        assert_eq!(
            sent.body,
            Some(json!({"uid": "acme_products", "primaryKey": "id"}))
        );
    }

    #[tokio::test]
    async fn settings_carry_the_contract_field_lists() {
        let (client, transport) = client(vec![accepted(1), accepted(2)]);
        client
            .update_settings(&index(), &IndexSettings::PRODUCTS)
            .await
            .unwrap();
        client
            .update_settings(&index(), &IndexSettings::INFO)
            .await
            .unwrap();
        let sent = transport.sent();
        assert_eq!(sent[0].method, Method::Patch);
        assert_eq!(sent[0].path, "/indexes/acme_products/settings");
        assert_eq!(
            sent[0].body,
            Some(json!({
                "searchableAttributes": ["name", "reference", "manufacturer", "category", "features_text", "description"],
                "filterableAttributes": ["price_minor", "availability", "category", "manufacturer", "condition", "gone_at"],
                "sortableAttributes": ["price_minor"],
            }))
        );
        assert_eq!(
            sent[1].body,
            Some(json!({
                "searchableAttributes": ["title", "text"],
                "filterableAttributes": ["kind"],
                "sortableAttributes": [],
            }))
        );
    }

    #[tokio::test]
    async fn documents_go_in_batches_of_a_thousand() {
        let (client, transport) = client(vec![accepted(1), accepted(2), accepted(3)]);
        let documents: Vec<Value> = (0..2_500).map(|i| json!({ "id": i.to_string() })).collect();
        let tasks = client.add_documents(&index(), &documents).await.unwrap();
        assert_eq!(tasks.iter().map(|t| t.get()).collect::<Vec<_>>(), [1, 2, 3]);
        let sent = transport.sent();
        let sizes: Vec<usize> = sent
            .iter()
            .map(|s| s.body.as_ref().unwrap().as_array().unwrap().len())
            .collect();
        assert_eq!(sizes, [1_000, 1_000, 500]);
        assert!(sent
            .iter()
            .all(|s| s.method == Method::Post && s.path == "/indexes/acme_products/documents"));

        let (client, transport) = client_with_none();
        assert_eq!(
            client.add_documents::<Value>(&index(), &[]).await,
            Ok(vec![])
        );
        assert!(transport.sent().is_empty());
    }

    fn client_with_none() -> (MeiliClient, Arc<ScriptedTransport>) {
        client(Vec::new())
    }

    #[tokio::test]
    async fn a_stock_update_is_a_partial_write_of_the_stock_fields() {
        let (client, transport) = client(vec![accepted(9)]);
        let patch = StockPatch::sold_out(
            ProductId::parse("188229").unwrap(),
            UnixSeconds::new(1_795_000_100),
        );
        client.update_stock(&index(), &[patch]).await.unwrap();
        let sent = only(&transport);
        assert_eq!(sent.method, Method::Put);
        assert_eq!(sent.path, "/indexes/acme_products/documents");
        assert_eq!(
            sent.body,
            Some(json!([{
                "id": "188229",
                "availability": "sold_out",
                "quantity": 0,
                "gone_at": 1_795_000_100u64,
                "updated_at": 1_795_000_100u64,
                "stock_checked_at": 1_795_000_100u64,
            }]))
        );
    }

    #[tokio::test]
    async fn a_delete_needs_a_condition() {
        let (client, transport) = client(vec![accepted(4)]);
        assert!(matches!(
            client.delete_by_filter(&index(), &Filter::new()).await,
            Err(DatastoreError::Invalid {
                field: "filter",
                ..
            })
        ));
        assert!(transport.sent().is_empty(), "nothing may be sent");

        let filter = Filter::new()
            .is("availability", "sold_out")
            .below("gone_at", 100);
        assert_eq!(
            client
                .delete_by_filter(&index(), &filter)
                .await
                .unwrap()
                .get(),
            4
        );
        let sent = only(&transport);
        assert_eq!(sent.path, "/indexes/acme_products/documents/delete");
        assert_eq!(
            sent.body,
            Some(json!({"filter": ["availability = \"sold_out\"", "gone_at < 100"]}))
        );
    }

    #[tokio::test]
    async fn swap_and_delete_index_have_the_service_shapes() {
        let (client, transport) = client(vec![accepted(5), accepted(6)]);
        let next = IndexUid::parse("acme_products_next").unwrap();
        client.swap_indexes(&index(), &next).await.unwrap();
        client.delete_index(&next).await.unwrap();
        let sent = transport.sent();
        assert_eq!(sent[0].method, Method::Post);
        assert_eq!(sent[0].path, "/swap-indexes");
        assert_eq!(
            sent[0].body,
            Some(json!([{"indexes": ["acme_products", "acme_products_next"]}]))
        );
        assert_eq!(sent[1].method, Method::Delete);
        assert_eq!(sent[1].path, "/indexes/acme_products_next");
        assert_eq!(sent[1].body, None);
    }

    #[tokio::test]
    async fn a_write_answered_without_a_task_id_is_not_a_write() {
        let (client, _) = client(vec![ScriptedTransport::reply(202, json!({}))]);
        assert!(matches!(
            client.create_index(&index()).await,
            Err(DatastoreError::Unavailable { .. })
        ));
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Doc {
        id: String,
        n: u32,
    }

    #[tokio::test]
    async fn a_search_sends_only_what_was_asked_and_reads_hits_and_excerpts() {
        let (client, transport) = client(vec![ScriptedTransport::reply(
            200,
            json!({
                "hits": [
                    {"id": "a", "n": 1, "_formatted": {"id": "a", "n": "1", "text": "…kolem uší…"}},
                    {"id": "b", "n": "not a number"},
                    {"id": "c", "n": 3},
                ],
                "estimatedTotalHits": 42,
            }),
        )]);
        let query = SearchQuery {
            q: "sluchátka".into(),
            filter: Filter::new().is("availability", "in_stock"),
            sort: Some(Sort {
                field: "price_minor",
                order: Order::Ascending,
            }),
            limit: 5,
            excerpt: Some(Excerpt {
                field: "text",
                words: 20,
            }),
        };
        let page: SearchPage<Doc> = client.search(&index(), &query).await.unwrap();
        assert_eq!(page.estimated_total, 42);
        assert_eq!(page.skipped, 1, "the hit that is not a Doc");
        assert_eq!(
            page.hits,
            vec![
                Hit {
                    doc: Doc {
                        id: "a".into(),
                        n: 1
                    },
                    excerpt: Some("…kolem uší…".into()),
                },
                Hit {
                    doc: Doc {
                        id: "c".into(),
                        n: 3
                    },
                    excerpt: None,
                },
            ]
        );
        let sent = only(&transport);
        assert_eq!(sent.method, Method::Post);
        assert_eq!(sent.path, "/indexes/acme_products/search");
        assert_eq!(sent.timeout, Duration::from_secs(3));
        assert_eq!(
            sent.body,
            Some(json!({
                "q": "sluchátka",
                "limit": 5,
                "filter": ["availability = \"in_stock\""],
                "sort": ["price_minor:asc"],
                "attributesToCrop": ["text"],
                "cropLength": 20,
            }))
        );
    }

    #[tokio::test]
    async fn a_bare_search_sends_the_words_and_a_limit_inside_the_service_range() {
        let (client, transport) = client(vec![
            ScriptedTransport::reply(200, json!({"hits": []})),
            ScriptedTransport::reply(200, json!({"hits": []})),
        ]);
        for (asked, sent_limit) in [(0, 1), (5_000, 1_000)] {
            let query = SearchQuery {
                q: String::new(),
                filter: Filter::new(),
                sort: None,
                limit: asked,
                excerpt: None,
            };
            let page: SearchPage<Doc> = client.search(&index(), &query).await.unwrap();
            assert!(page.hits.is_empty());
            assert_eq!(page.estimated_total, 0);
            let sent = transport.sent();
            assert_eq!(
                sent.last().unwrap().body,
                Some(json!({"q": "", "limit": sent_limit}))
            );
        }
    }

    #[tokio::test]
    async fn a_stored_product_comes_back_as_a_product() {
        let stored = json!({
            "v": 1, "id": "188229", "reference": "A1-8366",
            "name": "Bezdrátová sluchátka Example 1061T, černá",
            "description": "Bezdrátový headset pro hovory.",
            "price_minor": 440400, "price_original_minor": 749000, "currency": "CZK",
            "availability": "in_stock", "quantity": 1, "gone_at": null,
            "condition": "Rozbalené", "warranty_months": 24,
            "category": ["TV, PC a audio", "Sluchátka"], "manufacturer": "Example",
            "features": {"S Bluetooth": "ano"}, "features_text": "S Bluetooth: ano",
            "url": "https://shop.example/sluchatka/188229.html",
            "updated_at": 1_795_000_000u64, "stock_checked_at": 1_795_000_060u64,
            "_formatted": {"description": "Bezdrátový headset…"},
        });
        let (client, _) = client(vec![ScriptedTransport::reply(
            200,
            json!({"hits": [stored], "estimatedTotalHits": 1}),
        )]);
        let query = SearchQuery {
            q: "sluchátka".into(),
            filter: Filter::new(),
            sort: None,
            limit: 5,
            excerpt: Some(Excerpt {
                field: "description",
                words: 20,
            }),
        };
        let page: SearchPage<Product> = client.search(&index(), &query).await.unwrap();
        assert_eq!(page.skipped, 0);
        let hit = &page.hits[0];
        assert_eq!(hit.doc.id().as_str(), "188229");
        assert_eq!(hit.doc.availability(), Availability::InStock);
        assert_eq!(hit.doc.quantity(), Some(Quantity::new(1)));
        assert_eq!(hit.excerpt.as_deref(), Some("Bezdrátový headset…"));
    }

    #[tokio::test]
    async fn a_search_answer_without_hits_is_no_answer() {
        let (client, _) = client(vec![ScriptedTransport::reply(200, json!({"results": []}))]);
        let query = SearchQuery {
            q: "x".into(),
            filter: Filter::new(),
            sort: None,
            limit: 1,
            excerpt: None,
        };
        assert!(matches!(
            client.search::<Doc>(&index(), &query).await,
            Err(DatastoreError::Unavailable { .. })
        ));
    }

    #[tokio::test]
    async fn each_refusal_means_what_the_caller_must_do_next() {
        let body = |code: &str| json!({ "code": code, "message": "said the service" });
        let cases: Vec<(Reply, DatastoreError)> = vec![
            (
                ScriptedTransport::reply(401, body("missing_authorization_header")),
                DatastoreError::Auth {
                    code: "missing_authorization_header".into(),
                },
            ),
            (
                ScriptedTransport::reply(403, body("invalid_api_key")),
                DatastoreError::Auth {
                    code: "invalid_api_key".into(),
                },
            ),
            (
                ScriptedTransport::reply(404, body("index_not_found")),
                DatastoreError::MissingIndex {
                    index: "acme_products".into(),
                },
            ),
            (
                ScriptedTransport::reply(404, body("document_not_found")),
                DatastoreError::Rejected {
                    status: 404,
                    code: "document_not_found".into(),
                    message: "said the service".into(),
                },
            ),
            (
                ScriptedTransport::reply(400, body("invalid_search_filter")),
                DatastoreError::Rejected {
                    status: 400,
                    code: "invalid_search_filter".into(),
                    message: "said the service".into(),
                },
            ),
            (
                ScriptedTransport::reply(503, body("internal")),
                DatastoreError::Unavailable {
                    reason: "HTTP 503: said the service".into(),
                },
            ),
            (
                ScriptedTransport::reply(500, Value::Null),
                DatastoreError::Unavailable {
                    reason: "HTTP 500: ".into(),
                },
            ),
            (
                Err(TransportFailure::Timeout),
                DatastoreError::Unavailable {
                    reason: "no answer in time".into(),
                },
            ),
            (
                Err(TransportFailure::Network("connection refused".into())),
                DatastoreError::Unavailable {
                    reason: "connection refused".into(),
                },
            ),
            (
                Err(TransportFailure::BadBody("expected value".into())),
                DatastoreError::Unavailable {
                    reason: "an answer that is not JSON: expected value".into(),
                },
            ),
        ];
        let query = SearchQuery {
            q: "x".into(),
            filter: Filter::new(),
            sort: None,
            limit: 1,
            excerpt: None,
        };
        for (reply, expected) in cases {
            let (client, _) = client(vec![reply]);
            assert_eq!(client.search::<Doc>(&index(), &query).await, Err(expected));
        }
    }

    #[tokio::test]
    async fn a_long_service_message_is_clipped() {
        let (client, _) = client(vec![ScriptedTransport::reply(
            400,
            json!({"code": "bad_request", "message": "ž".repeat(1_000)}),
        )]);
        match client.create_index(&index()).await {
            Err(DatastoreError::Rejected { message, .. }) => {
                assert_eq!(message.chars().count(), 300)
            }
            other => panic!("{other:?}"),
        }
    }

    fn task_status(status: &str) -> Reply {
        ScriptedTransport::reply(200, json!({ "uid": 7, "status": status }))
    }

    #[tokio::test]
    async fn waiting_ends_when_the_task_has_succeeded() {
        let (client, transport) = client(vec![
            task_status("enqueued"),
            task_status("processing"),
            task_status("succeeded"),
        ]);
        assert_eq!(
            client.wait_task(TaskUid(7), Duration::from_secs(5)).await,
            Ok(())
        );
        let sent = transport.sent();
        assert_eq!(sent.len(), 3);
        assert!(sent
            .iter()
            .all(|s| s.method == Method::Get && s.path == "/tasks/7"));
    }

    #[tokio::test]
    async fn an_accepted_write_that_then_failed_is_an_error_with_the_service_reason() {
        for status in ["failed", "canceled"] {
            let (client, _) = client(vec![ScriptedTransport::reply(
                200,
                json!({
                    "uid": 7,
                    "status": status,
                    "error": {"code": "missing_document_id", "message": "a document has no id"},
                }),
            )]);
            assert_eq!(
                client.wait_task(TaskUid(7), Duration::from_secs(5)).await,
                Err(DatastoreError::TaskFailed {
                    task: 7,
                    code: "missing_document_id".into(),
                    message: "a document has no id".into(),
                })
            );
        }
    }

    #[tokio::test]
    async fn waiting_gives_up_at_the_limit_and_says_which_task() {
        let (client, transport) = client(vec![task_status("enqueued")]);
        assert_eq!(
            client.wait_task(TaskUid(7), Duration::ZERO).await,
            Err(DatastoreError::TaskTimeout { task: 7 })
        );
        assert_eq!(transport.sent().len(), 1, "it asks once before giving up");
    }

    #[tokio::test]
    async fn a_status_this_client_does_not_know_is_not_taken_for_success() {
        let (client, _) = client(vec![task_status("paused")]);
        assert!(matches!(
            client.wait_task(TaskUid(7), Duration::from_secs(5)).await,
            Err(DatastoreError::Unavailable { .. })
        ));
    }

    #[tokio::test]
    async fn wait_all_stops_at_the_first_task_that_did_not_succeed() {
        let (client, transport) = client(vec![
            task_status("succeeded"),
            ScriptedTransport::reply(
                200,
                json!({"status": "failed", "error": {"code": "x", "message": "y"}}),
            ),
            task_status("succeeded"),
        ]);
        let result = client
            .wait_all(
                &[TaskUid(1), TaskUid(2), TaskUid(3)],
                Duration::from_secs(5),
            )
            .await;
        assert!(matches!(
            result,
            Err(DatastoreError::TaskFailed { task: 2, .. })
        ));
        assert_eq!(transport.sent().len(), 2);
    }
}
