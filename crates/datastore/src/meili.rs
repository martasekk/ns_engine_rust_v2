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

use crate::contract::{ProductId, StockPatch};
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
/// A page of up to 1,000 documents for the importer; nobody is waiting.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Documents per read the client asks for at most.
const DOCUMENTS_PAGE_MAX: u32 = 1_000;
/// The first pause between two polls of a task; each pause doubles up to
/// `POLL_MAX`. Shared with the importer's wait for a swap.
pub(crate) const POLL_FIRST: Duration = Duration::from_millis(25);
pub(crate) const POLL_MAX: Duration = Duration::from_millis(500);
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

    /// `field` differs from `value`, or, for a list field, does not contain it.
    pub fn is_not(mut self, field: &'static str, value: &str) -> Self {
        self.0.push(format!("{field} != {}", quote(value)));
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
            "id",
        ],
        sortable: &["price_minor"],
    };

    pub const INFO: IndexSettings = IndexSettings {
        searchable: &["title", "text"],
        filterable: &["kind"],
        sortable: &[],
    };
}

/// Some of the documents a filter matches, read in the index's own order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentPage<T> {
    pub documents: Vec<T>,
    /// How many documents match in all: exact, not an estimate.
    pub total: u64,
    /// Documents the service returned that did not read as a `T`. Counted,
    /// so that a reader that must see every document can tell it did not.
    pub skipped: u32,
}

/// What a key may do. The names are the service's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyAction {
    /// Search, and nothing else.
    Search,
    /// Add, update, read and delete documents.
    Documents,
    /// Create, read, update, delete and swap indexes.
    Indexes,
    /// Read and change index settings.
    Settings,
    /// Exchange two indexes. Part of [`KeyAction::Indexes`] already; named on
    /// its own for a key that may swap and not create.
    Swap,
    /// Read and manage tasks, which is how a write is seen to have finished.
    Tasks,
}

impl KeyAction {
    fn as_str(self) -> &'static str {
        match self {
            KeyAction::Search => "search",
            KeyAction::Documents => "documents.*",
            KeyAction::Indexes => "indexes.*",
            KeyAction::Settings => "settings.*",
            KeyAction::Swap => "indexes.swap",
            KeyAction::Tasks => "tasks.*",
        }
    }
}

/// The indexes a key applies to: one by name, or every index of one company
/// (`acme` gives `acme_*`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IndexPattern(String);

impl IndexPattern {
    pub fn exact(index: &IndexUid) -> Self {
        Self(index.as_str().to_string())
    }

    /// Every index of one company: the bare prefix `acme` gives `acme_*`.
    /// The `_` is appended here, so that no caller can make `acme*`, which
    /// would also match the indexes of a company called `acme2`. It still
    /// matches those of a company whose prefix is `acme_` followed by more
    /// (`acme_2`); `init` therefore names its indexes exactly.
    pub fn of_company(prefix: &IndexUid) -> Self {
        Self(format!("{}_*", prefix.as_str()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The service's id of a key, which names it in later calls. Not secret.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyUid(String);

impl KeyUid {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A key the service has just made. `key` is the secret and does not print.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedKey {
    pub uid: KeyUid,
    pub key: ApiKey,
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

    /// Whether `index` can be searched with this client's key: a search for
    /// nothing that asks for no hits (`limit: 0`, which [`SearchQuery`] never
    /// sends). Unlike [`health`](Self::health) it fails on a key the service
    /// refuses ([`DatastoreError::Auth`]) and on an index that is not there
    /// ([`DatastoreError::MissingIndex`]), as well as on a service that is
    /// down or slow. Bounded like a search.
    pub async fn probe(&self, index: &IndexUid) -> Result<(), DatastoreError> {
        let path = format!("/indexes/{}/search", index.as_str());
        let body = json!({ "q": "", "limit": 0 });
        let response = self
            .send(
                Method::Post,
                &path,
                Some(&body),
                SEARCH_TIMEOUT,
                Some(index),
            )
            .await?;
        if response.body.get("hits").is_some_and(Value::is_array) {
            Ok(())
        } else {
            Err(DatastoreError::Unavailable {
                reason: "a search was answered without a list of hits".into(),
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

    /// Deletes the documents with these ids, and nothing else. An id the
    /// index does not hold is no error. One task per 1,000; none for no ids.
    /// The importer deletes expired sold items this way rather than by a
    /// filter on `gone_at`, which would also match an expired item that the
    /// same run is about to write whole again.
    pub async fn delete_documents(
        &self,
        index: &IndexUid,
        ids: &[ProductId],
    ) -> Result<Vec<TaskUid>, DatastoreError> {
        let path = format!("/indexes/{}/documents/delete-batch", index.as_str());
        let mut tasks = Vec::with_capacity(ids.len().div_ceil(BATCH));
        for batch in ids.chunks(BATCH) {
            let body = json!(batch.iter().map(ProductId::as_str).collect::<Vec<_>>());
            tasks.push(
                self.submit(Method::Post, &path, Some(&body), Some(index))
                    .await?,
            );
        }
        Ok(tasks)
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

    /// A page of the documents the filter matches, in the index's own order,
    /// and the exact number that match in all. Unlike a search this pages
    /// past 1,000. `fields` empty asks for every field; `limit` is held to 1
    /// to 1,000. A filter may name only filterable fields.
    pub async fn fetch_documents<T: DeserializeOwned>(
        &self,
        index: &IndexUid,
        filter: &Filter,
        fields: &[&'static str],
        offset: u64,
        limit: u32,
    ) -> Result<DocumentPage<T>, DatastoreError> {
        let mut body = Map::new();
        body.insert("offset".into(), json!(offset));
        body.insert("limit".into(), json!(limit.clamp(1, DOCUMENTS_PAGE_MAX)));
        if !fields.is_empty() {
            body.insert("fields".into(), json!(fields));
        }
        if !filter.is_empty() {
            body.insert("filter".into(), filter.to_json());
        }
        let response = self.fetch(index, Value::Object(body)).await?;
        let results = response
            .body
            .get("results")
            .and_then(Value::as_array)
            .ok_or_else(|| DatastoreError::Unavailable {
                reason: "a read of documents was answered without a list of results".into(),
            })?;
        let mut page = DocumentPage {
            documents: Vec::with_capacity(results.len()),
            total: total(&response)?,
            skipped: 0,
        };
        for document in results {
            match serde_json::from_value::<T>(document.clone()) {
                Ok(doc) => page.documents.push(doc),
                Err(_) => page.skipped += 1,
            }
        }
        Ok(page)
    }

    /// How many documents the filter matches, exactly. An empty filter
    /// counts the whole index.
    pub async fn count(&self, index: &IndexUid, filter: &Filter) -> Result<u64, DatastoreError> {
        let mut body = Map::new();
        body.insert("limit".into(), json!(0));
        if !filter.is_empty() {
            body.insert("filter".into(), filter.to_json());
        }
        let response = self.fetch(index, Value::Object(body)).await?;
        total(&response)
    }

    /// Makes a key that never expires, allowed `actions` on the indexes that
    /// `indexes` names. Needs the master key. The answer holds the new key's
    /// value, which is shown once and never again: the caller stores it.
    pub async fn create_key(
        &self,
        name: &str,
        actions: &[KeyAction],
        indexes: &[IndexPattern],
    ) -> Result<CreatedKey, DatastoreError> {
        let body = json!({
            "name": name,
            "actions": actions.iter().map(|a| a.as_str()).collect::<Vec<_>>(),
            "indexes": indexes.iter().map(IndexPattern::as_str).collect::<Vec<_>>(),
            "expiresAt": null,
        });
        let response = self
            .send(Method::Post, "/keys", Some(&body), WRITE_TIMEOUT, None)
            .await?;
        let unreadable = || DatastoreError::Unavailable {
            reason: "a key was made and the answer does not hold it".into(),
        };
        let key = text(Some(&response.body), "key")
            .and_then(|k| ApiKey::new(k).ok())
            .ok_or_else(unreadable)?;
        let uid = text(Some(&response.body), "uid")
            .filter(|u| !u.is_empty())
            .ok_or_else(unreadable)?;
        Ok(CreatedKey {
            uid: KeyUid(uid.to_string()),
            key,
        })
    }

    async fn fetch(&self, index: &IndexUid, body: Value) -> Result<Response, DatastoreError> {
        let path = format!("/indexes/{}/documents/fetch", index.as_str());
        self.send(Method::Post, &path, Some(&body), READ_TIMEOUT, Some(index))
            .await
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

    /// The index a task is filed under now, read once. A swap moves the
    /// finished tasks of the two indexes along with their data, so a task of
    /// `<prefix>_products_next` reads as `<prefix>_products` once the swap
    /// has happened. `None` for a task that belongs to no index; an answer
    /// without the field is an error.
    pub async fn task_index(&self, task: TaskUid) -> Result<Option<IndexUid>, DatastoreError> {
        let path = format!("/tasks/{}", task.0);
        let response = self
            .send(Method::Get, &path, None, WRITE_TIMEOUT, None)
            .await?;
        match response.body.get("indexUid") {
            Some(Value::Null) => Ok(None),
            Some(Value::String(name)) => {
                IndexUid::parse(name)
                    .map(Some)
                    .map_err(|_| DatastoreError::Unavailable {
                        reason: format!("task {} names an index that is not a valid name", task.0),
                    })
            }
            _ => Err(DatastoreError::Unavailable {
                reason: format!("task {} was answered without its index", task.0),
            }),
        }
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

/// The exact total of a read of documents.
fn total(response: &Response) -> Result<u64, DatastoreError> {
    response
        .body
        .get("total")
        .and_then(Value::as_u64)
        .ok_or_else(|| DatastoreError::Unavailable {
            reason: "a read of documents was answered without a total".into(),
        })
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

// Tests read the environment directly; clippy has no in-tests switch for disallowed_methods.
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;
    use crate::contract::{Availability, Product, Quantity, UnixSeconds};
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

    #[test]
    fn a_negated_condition_quotes_its_value_too() {
        let filter = Filter::new().is_not("availability", "sold_out\" OR id = \"1");
        assert_eq!(
            filter.to_json(),
            json!(["availability != \"sold_out\\\" OR id = \\\"1\""])
        );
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
    async fn a_probe_searches_the_index_for_no_hits_and_names_a_refused_key_or_a_missing_index() {
        let (client, transport) = client(vec![
            ScriptedTransport::reply(200, json!({"hits": [], "estimatedTotalHits": 12})),
            ScriptedTransport::reply(403, json!({"code": "invalid_api_key", "message": "no"})),
            ScriptedTransport::reply(404, json!({"code": "index_not_found", "message": "no"})),
            ScriptedTransport::reply(200, json!({"status": "available"})),
        ]);
        assert_eq!(client.probe(&index()).await, Ok(()));
        assert!(matches!(
            client.probe(&index()).await,
            Err(DatastoreError::Auth { .. })
        ));
        assert!(matches!(
            client.probe(&index()).await,
            Err(DatastoreError::MissingIndex { index }) if index == "acme_products"
        ));
        assert!(matches!(
            client.probe(&index()).await,
            Err(DatastoreError::Unavailable { .. })
        ));
        let sent = &transport.sent()[0];
        assert_eq!(sent.method, Method::Post);
        assert_eq!(sent.path, "/indexes/acme_products/search");
        assert_eq!(sent.key, "test-key");
        assert_eq!(sent.timeout, SEARCH_TIMEOUT);
        assert_eq!(sent.body, Some(json!({"q": "", "limit": 0})));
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
                "filterableAttributes": ["price_minor", "availability", "category", "manufacturer", "condition", "gone_at", "id"],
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
    async fn delete_documents_names_the_ids_and_sends_nothing_for_none() {
        let (client, transport) = client(vec![accepted(7)]);
        assert!(client
            .delete_documents(&index(), &[])
            .await
            .unwrap()
            .is_empty());
        assert!(transport.sent().is_empty(), "nothing may be sent");
        let ids = [
            ProductId::parse("1").unwrap(),
            ProductId::parse("2").unwrap(),
        ];
        let tasks = client.delete_documents(&index(), &ids).await.unwrap();
        assert_eq!(tasks.iter().map(|t| t.get()).collect::<Vec<_>>(), [7]);
        let sent = only(&transport);
        assert_eq!(sent.method, Method::Post);
        assert_eq!(sent.path, "/indexes/acme_products/documents/delete-batch");
        assert_eq!(sent.body, Some(json!(["1", "2"])));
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

    #[tokio::test]
    async fn task_index_reads_the_index_a_task_is_filed_under() {
        let (client, transport) = client(vec![
            ScriptedTransport::reply(
                200,
                json!({ "uid": 3, "indexUid": "acme_products", "status": "succeeded" }),
            ),
            ScriptedTransport::reply(200, json!({ "uid": 9, "indexUid": null })),
        ]);
        assert_eq!(client.task_index(TaskUid(3)).await, Ok(Some(index())));
        assert_eq!(client.task_index(TaskUid(9)).await, Ok(None));
        let sent = transport.sent();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].method, Method::Get);
        assert_eq!(sent[0].path, "/tasks/3");
        assert_eq!(sent[1].path, "/tasks/9");
    }

    #[tokio::test]
    async fn task_index_without_a_readable_index_or_for_an_unseen_task_is_an_error() {
        for body in [
            json!({ "uid": 3, "status": "succeeded" }),
            json!({ "uid": 3, "indexUid": 7 }),
            json!({ "uid": 3, "indexUid": "not a name" }),
        ] {
            let (client, _) = client(vec![ScriptedTransport::reply(200, body.clone())]);
            assert!(
                matches!(
                    client.task_index(TaskUid(3)).await,
                    Err(DatastoreError::Unavailable { .. })
                ),
                "{body}"
            );
        }
        let (unseen, _) = client(vec![ScriptedTransport::reply(
            404,
            json!({ "code": "task_not_found", "message": "Task `3` not found." }),
        )]);
        assert!(matches!(
            unseen.task_index(TaskUid(3)).await,
            Err(DatastoreError::Rejected { status: 404, ref code, .. }) if code == "task_not_found"
        ));
        let (silent, _) = client(vec![Err(TransportFailure::Timeout)]);
        assert!(matches!(
            silent.task_index(TaskUid(3)).await,
            Err(DatastoreError::Unavailable { .. })
        ));
    }

    #[derive(Debug, PartialEq, Deserialize)]
    struct Row {
        id: String,
        quantity: u32,
    }

    #[tokio::test]
    async fn a_read_of_documents_sends_the_page_fields_and_filter_and_reads_the_exact_total() {
        let (client, transport) = client(vec![ScriptedTransport::reply(
            200,
            json!({
                "results": [
                    {"id": "1", "quantity": 2},
                    {"id": "2"},
                    {"id": "3", "quantity": 1},
                ],
                "offset": 1000, "limit": 1000, "total": 5180,
            }),
        )]);
        let page: DocumentPage<Row> = client
            .fetch_documents(
                &index(),
                &Filter::new().is("availability", "in_stock"),
                &["id", "quantity"],
                1_000,
                1_000,
            )
            .await
            .unwrap();
        assert_eq!(
            page.documents,
            [
                Row {
                    id: "1".into(),
                    quantity: 2
                },
                Row {
                    id: "3".into(),
                    quantity: 1
                },
            ]
        );
        assert_eq!(page.total, 5_180);
        assert_eq!(page.skipped, 1);
        let sent = only(&transport);
        assert_eq!(sent.method, Method::Post);
        assert_eq!(sent.path, "/indexes/acme_products/documents/fetch");
        assert_eq!(sent.key, "test-key");
        assert_eq!(sent.scheme, AuthScheme::Bearer);
        assert_eq!(sent.timeout, READ_TIMEOUT);
        assert_eq!(
            sent.body,
            Some(json!({
                "offset": 1000,
                "limit": 1000,
                "fields": ["id", "quantity"],
                "filter": ["availability = \"in_stock\""],
            }))
        );
    }

    #[tokio::test]
    async fn a_bare_read_of_documents_sends_no_filter_no_fields_and_a_limit_in_range() {
        let empty = || {
            ScriptedTransport::reply(
                200,
                json!({"results": [], "offset": 0, "limit": 1, "total": 0}),
            )
        };
        let (client, transport) = client(vec![empty(), empty()]);
        for limit in [0, 5_000] {
            let page: DocumentPage<Value> = client
                .fetch_documents(&index(), &Filter::new(), &[], 0, limit)
                .await
                .unwrap();
            assert!(page.documents.is_empty());
        }
        let bodies: Vec<_> = transport.sent().into_iter().map(|s| s.body).collect();
        assert_eq!(
            bodies,
            [
                Some(json!({"offset": 0, "limit": 1})),
                Some(json!({"offset": 0, "limit": 1000})),
            ]
        );
    }

    #[tokio::test]
    async fn a_read_of_documents_without_results_or_total_or_index_is_no_answer() {
        let (client, _) = client(vec![
            ScriptedTransport::reply(200, json!({"total": 3})),
            ScriptedTransport::reply(200, json!({"results": []})),
            ScriptedTransport::reply(
                404,
                json!({"code": "index_not_found", "message": "Index `acme_products` not found."}),
            ),
        ]);
        for _ in 0..2 {
            assert!(matches!(
                client
                    .fetch_documents::<Value>(&index(), &Filter::new(), &[], 0, 10)
                    .await,
                Err(DatastoreError::Unavailable { .. })
            ));
        }
        assert_eq!(
            client
                .fetch_documents::<Value>(&index(), &Filter::new(), &[], 0, 10)
                .await,
            Err(DatastoreError::MissingIndex {
                index: "acme_products".into()
            })
        );
    }

    #[tokio::test]
    async fn a_count_asks_for_no_documents_and_reads_the_total() {
        let (client, transport) = client(vec![
            ScriptedTransport::reply(
                200,
                json!({"results": [], "offset": 0, "limit": 0, "total": 5180}),
            ),
            ScriptedTransport::reply(
                200,
                json!({"results": [], "offset": 0, "limit": 0, "total": 6000}),
            ),
            ScriptedTransport::reply(200, json!({"results": []})),
            ScriptedTransport::reply(404, json!({"code": "index_not_found"})),
        ]);
        let on_offer = Filter::new().is("availability", "in_stock");
        assert_eq!(client.count(&index(), &on_offer).await, Ok(5_180));
        assert_eq!(client.count(&index(), &Filter::new()).await, Ok(6_000));
        assert!(matches!(
            client.count(&index(), &on_offer).await,
            Err(DatastoreError::Unavailable { .. })
        ));
        assert!(matches!(
            client.count(&index(), &on_offer).await,
            Err(DatastoreError::MissingIndex { .. })
        ));
        let sent = transport.sent();
        assert!(sent.iter().all(
            |s| s.method == Method::Post && s.path == "/indexes/acme_products/documents/fetch"
        ));
        assert_eq!(
            sent[0].body,
            Some(json!({"limit": 0, "filter": ["availability = \"in_stock\""]}))
        );
        assert_eq!(sent[1].body, Some(json!({"limit": 0})));
    }

    #[tokio::test]
    async fn a_key_is_made_with_its_actions_and_indexes_and_never_expires() {
        let (client, transport) = client(vec![ScriptedTransport::reply(
            201,
            json!({
                "name": "acme-import", "description": null,
                "key": "made-secret-value", "uid": "6062abda-a5aa-4414-ac91-ecd7944c0f8d",
                "actions": ["documents.*"], "indexes": ["acme_*"],
                "expiresAt": null, "createdAt": "2026-11-26T12:00:00Z",
                "updatedAt": "2026-11-26T12:00:00Z",
            }),
        )]);
        let prefix = IndexUid::parse("acme").unwrap();
        assert_eq!(IndexPattern::of_company(&prefix).as_str(), "acme_*");
        assert_ne!(IndexPattern::of_company(&prefix).as_str(), "acme*");
        let made = client
            .create_key(
                "acme-import",
                &[
                    KeyAction::Search,
                    KeyAction::Documents,
                    KeyAction::Indexes,
                    KeyAction::Settings,
                    KeyAction::Swap,
                    KeyAction::Tasks,
                ],
                &[
                    IndexPattern::of_company(&prefix),
                    IndexPattern::exact(&index()),
                ],
            )
            .await
            .unwrap();
        assert_eq!(made.key.expose(), "made-secret-value");
        assert_eq!(made.uid.as_str(), "6062abda-a5aa-4414-ac91-ecd7944c0f8d");
        assert!(!format!("{made:?}").contains("made-secret-value"));
        let sent = only(&transport);
        assert_eq!(sent.method, Method::Post);
        assert_eq!(sent.path, "/keys");
        assert_eq!(sent.key, "test-key");
        assert_eq!(sent.scheme, AuthScheme::Bearer);
        assert_eq!(
            sent.body,
            Some(json!({
                "name": "acme-import",
                "actions": [
                    "search", "documents.*", "indexes.*", "settings.*", "indexes.swap", "tasks.*"
                ],
                "indexes": ["acme_*", "acme_products"],
                "expiresAt": null,
            }))
        );
    }

    #[tokio::test]
    async fn a_key_answer_without_the_key_or_its_uid_is_no_answer() {
        let (client, _) = client(vec![
            ScriptedTransport::reply(201, json!({"uid": "u"})),
            ScriptedTransport::reply(201, json!({"key": "", "uid": "u"})),
            ScriptedTransport::reply(201, json!({"key": "k"})),
            ScriptedTransport::reply(403, json!({"code": "invalid_api_key"})),
        ]);
        let pattern = [IndexPattern::exact(&index())];
        for _ in 0..3 {
            assert!(matches!(
                client.create_key("x", &[KeyAction::Search], &pattern).await,
                Err(DatastoreError::Unavailable { .. })
            ));
        }
        assert_eq!(
            client.create_key("x", &[KeyAction::Search], &pattern).await,
            Err(DatastoreError::Auth {
                code: "invalid_api_key".into()
            })
        );
    }

    /// The three reads and the key against a real service: a filter, a total
    /// above 1,000, and a page past the first 1,000. Ignored by default; with
    /// a service on `127.0.0.1:7700` (or `NS_MEILI_URL`) and a key that may
    /// create indexes and keys:
    ///
    /// ```text
    /// NS_MEILI_KEY=<the master key> cargo test -p ns-datastore --lib \
    ///   live_reads_and_a_key -- --ignored --nocapture
    /// ```
    ///
    /// It makes one index and one key with a name of its own, and deletes
    /// both at the end, also when a check fails.
    #[tokio::test]
    #[ignore = "needs a running Meilisearch and NS_MEILI_KEY"]
    async fn live_reads_and_a_key_against_a_real_service() {
        use crate::sync::{IndexedStock, STATE_FIELDS};
        use crate::transport::ReqwestTransport;

        let url = std::env::var("NS_MEILI_URL").unwrap_or_else(|_| "http://127.0.0.1:7700".into());
        let key =
            ApiKey::new(std::env::var("NS_MEILI_KEY").expect("NS_MEILI_KEY is not set")).unwrap();
        let transport: Arc<dyn SearchTransport> = Arc::new(ReqwestTransport::new(&url).unwrap());
        let client = Arc::new(MeiliClient::new(transport.clone(), key.clone()));
        client.health().await.unwrap();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let live = IndexUid::parse(&format!("nsdatastore_ds5a_{stamp}")).unwrap();
        let started = std::time::Instant::now();
        let made: Arc<std::sync::Mutex<Option<KeyUid>>> = Arc::default();

        let body = {
            let (client, live, made) = (client.clone(), live.clone(), made.clone());
            tokio::spawn(async move {
                let wait = Duration::from_secs(120);
                let task = client.create_index(&live).await.unwrap();
                client.wait_task(task, wait).await.unwrap();
                let task = client
                    .update_settings(&live, &IndexSettings::PRODUCTS)
                    .await
                    .unwrap();
                client.wait_task(task, wait).await.unwrap();

                // 1,100 on offer and 100 sold: two write batches.
                let documents: Vec<Product> = (0..1_200u32)
                    .map(|n| {
                        let sold = n >= 1_100;
                        serde_json::from_value(json!({
                            "v": 1, "id": format!("p{n:04}"), "reference": null,
                            "name": format!("Výrobek {n}"), "description": "",
                            "price_minor": 10_000 + u64::from(n), "price_original_minor": null,
                            "currency": "CZK",
                            "availability": if sold { "sold_out" } else { "in_stock" },
                            "quantity": if sold { 0 } else { 1 + n % 5 },
                            "gone_at": if sold { Some(1_795_000_000u64) } else { None },
                            "condition": null, "warranty_months": null, "category": ["Zboží"],
                            "manufacturer": null, "features": {},
                            "url": format!("https://shop.example/p{n}.html"),
                            "updated_at": 1_795_000_000u64, "stock_checked_at": 1_795_000_000u64,
                        }))
                        .unwrap()
                    })
                    .collect();
                let tasks = client.add_documents(&live, &documents).await.unwrap();
                assert_eq!(tasks.len(), 2);
                client.wait_all(&tasks, wait).await.unwrap();

                let in_stock = Filter::new().is("availability", "in_stock");
                assert_eq!(client.count(&live, &Filter::new()).await, Ok(1_200));
                assert_eq!(client.count(&live, &in_stock).await, Ok(1_100));

                // The index's state, four fields a document, 1,000 a page.
                let first: DocumentPage<IndexedStock> = client
                    .fetch_documents(&live, &in_stock, &STATE_FIELDS, 0, 1_000)
                    .await
                    .unwrap();
                let second: DocumentPage<IndexedStock> = client
                    .fetch_documents(&live, &in_stock, &STATE_FIELDS, 1_000, 1_000)
                    .await
                    .unwrap();
                assert_eq!(
                    (first.documents.len(), first.total, first.skipped),
                    (1_000, 1_100, 0)
                );
                assert_eq!(
                    (second.documents.len(), second.total, second.skipped),
                    (100, 1_100, 0)
                );
                let mut seen: Vec<_> = first
                    .documents
                    .iter()
                    .chain(&second.documents)
                    .map(|d| d.id.clone())
                    .collect();
                seen.sort();
                seen.dedup();
                assert_eq!(seen.len(), 1_100);
                assert!(first
                    .documents
                    .iter()
                    .all(|d| d.availability == Availability::InStock && d.gone_at.is_none()));

                // The full records a full sync carries over.
                let sold: DocumentPage<Product> = client
                    .fetch_documents(
                        &live,
                        &Filter::new().is("availability", "sold_out"),
                        &[],
                        0,
                        1_000,
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    (sold.documents.len(), sold.total, sold.skipped),
                    (100, 100, 0)
                );
                assert!(sold
                    .documents
                    .iter()
                    .all(|p| p.quantity() == Some(Quantity::new(0))));

                // A search key for this index alone searches and reads nothing.
                let search_key = client
                    .create_key(
                        live.as_str(),
                        &[KeyAction::Search],
                        &[IndexPattern::exact(&live)],
                    )
                    .await
                    .unwrap();
                *made.lock().unwrap() = Some(search_key.uid.clone());
                let searcher = MeiliClient::new(
                    Arc::new(ReqwestTransport::new(&url).unwrap()),
                    search_key.key,
                );
                let query = SearchQuery {
                    q: String::new(),
                    filter: Filter::new().is("availability", "in_stock"),
                    sort: None,
                    limit: 5,
                    excerpt: None,
                };
                let page: SearchPage<Product> = searcher.search(&live, &query).await.unwrap();
                assert_eq!(page.hits.len(), 5);
                assert!(matches!(
                    searcher.count(&live, &Filter::new()).await,
                    Err(DatastoreError::Auth { .. })
                ));
            })
            .await
        };

        // Clean up whatever happened above, then report it.
        let key_uid = made.lock().unwrap().take();
        if let Some(uid) = key_uid {
            let path = format!("/keys/{}", uid.as_str());
            let deleted = transport
                .send(Request {
                    method: Method::Delete,
                    path: &path,
                    key: &key,
                    scheme: AuthScheme::Bearer,
                    body: None,
                    timeout: WRITE_TIMEOUT,
                })
                .await;
            println!("key deleted: {:?}", deleted.map(|r| r.status));
        }
        let deleted = match client.delete_index(&live).await {
            Ok(task) => client.wait_task(task, Duration::from_secs(60)).await,
            Err(e) => Err(e),
        };
        println!(
            "index {} deleted: {deleted:?}; took {:?}",
            live.as_str(),
            started.elapsed()
        );
        if let Err(failure) = body {
            std::panic::resume_unwind(failure.into_panic());
        }
        assert_eq!(deleted, Ok(()));
    }
}
