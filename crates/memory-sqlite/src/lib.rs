use async_trait::async_trait;
use nscore::{
    ArtifactId, Event, EventId, Fact, FactState, MemoryStore, SessionId, StoreError, Timestamp,
    Trust,
};
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;
use tokio::sync::Mutex;

mod activity;
mod conversations;
mod inbox;

pub struct SqliteStore {
    conn: Mutex<Connection>,
    /// M9 T3.1/T3.2: the activation prior's knobs, off by default.
    ///
    /// On the struct rather than on the `MemoryStore` method: the trait has
    /// four implementors, two of them test doubles with no opinion about
    /// ranking, and a builder leaves every `open()` call site and both
    /// conformance suites untouched.
    activation: nscore::Activation,
    /// M8 T3.1/T3.2: the embedder and cross-encoder the hybrid path uses.
    ///
    /// `None` — the default, and every store opened by a test that has not
    /// asked for one — is today's behaviour exactly: no vector is ever
    /// written, `search_turns_hybrid` is `search_turns_in`, and nothing here
    /// touches the network.
    encoder: Option<std::sync::Arc<dyn nscore::TextEncoder>>,
    recall: Recall,
}

/// The two knobs M8 T3.5 names, carried on the store because the store is
/// what spends them.
#[derive(Debug, Clone, Copy)]
pub struct Recall {
    /// Candidates each arm contributes before fusion.
    ///
    /// Default 10, and the number is measured rather than chosen: with
    /// bge-m3 **wider is worse** — 8% paraphrase miss at k=10 against 17% at
    /// 20, 30 and 48, at two to four times the latency (M8 §6). Every
    /// candidate past the tenth is another chance for the cross-encoder to
    /// promote a distractor.
    pub coarse_k: usize,
    /// How long the whole hybrid path may take before it gives up and
    /// returns the lexical list it already has. A recall that would hold a
    /// turn is worth less than a worse recall that does not.
    pub rerank_budget_ms: u64,
}

impl Default for Recall {
    fn default() -> Self {
        Self {
            coarse_k: 10,
            rerank_budget_ms: 800,
        }
    }
}

/// Little-endian f32s. A vector is opaque to SQLite and is read back only
/// beside the `dim` and `model` that were written with it.
fn vector_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn blob_vector(b: &[u8]) -> Vec<f32> {
    // `as_chunks` gives `&[u8; 4]` directly, so `from_le_bytes` takes the
    // array rather than one rebuilt element by element behind four bounds
    // checks. A trailing partial chunk is a truncated blob and is dropped,
    // which is what `chunks_exact` did.
    let (whole, _tail) = b.as_chunks::<4>();
    whole.iter().copied().map(f32::from_le_bytes).collect()
}

/// One stored turn vector, with the line it belongs to.
///
/// A six-field tuple before this, read back as `r.1`, `r.3`, `r.4` at four
/// call sites — including the one that builds a `TurnHit` out of it, where
/// every field is positional and none is named.
struct TurnVector {
    /// The `events` rowid the vector was stored against.
    row: i64,
    session: SessionId,
    turn: u32,
    speaker: &'static str,
    text: String,
    vector: Vec<f32>,
}

/// RC-3: run one encoder call on its own task and wait for it until
/// `deadline`, no later.
///
/// The call is not cancelled when the wait ends. It finishes on its own and
/// ends by the client's own timeout, so the local client still sees every
/// call it made and its two-failures rule still holds, and [`MemoEncoder`]
/// keeps a late answer for the next search of the same question. An encoder
/// that panics costs the search its hybrid result, not the turn.
async fn within<T: Send + 'static>(
    deadline: tokio::time::Instant,
    what: &'static str,
    call: impl std::future::Future<Output = Result<T, StoreError>> + Send + 'static,
) -> Result<T, StoreError> {
    match tokio::time::timeout_at(deadline, tokio::spawn(call)).await {
        Ok(Ok(answer)) => answer,
        Ok(Err(e)) => Err(StoreError::Io(format!("{what} did not finish: {e}"))),
        Err(_) => Err(StoreError::Io(format!("{what} over budget"))),
    }
}

/// How many answers of each kind [`MemoEncoder`] keeps.
const MEMO_ENTRIES: usize = 32;

/// RC-2: the encoder a store was given, with its last answers kept.
///
/// One turn searches the same facts with the same question once for every
/// emitter call and once more for the reply, and a Deep turn embeds that
/// question again for its turn search. Every one of those searches asked the
/// service the same thing. This keeps the last [`MEMO_ENTRIES`] question
/// vectors and the last [`MEMO_ENTRIES`] rerank answers, in memory only, and
/// answers a repeat from them.
///
/// A rerank answer is found again only for the same question, the same
/// documents in the same order and the same `k`; the documents are kept as
/// a hash, not as text. A fact written between two searches changes the
/// documents, so the rerank is asked again. Passage embeddings — the
/// backfill and the write path — go straight through, and a failed call is
/// never kept.
struct MemoEncoder {
    inner: std::sync::Arc<dyn nscore::TextEncoder>,
    memo: std::sync::Mutex<Memo>,
}

#[derive(Default)]
struct Memo {
    queries: std::collections::VecDeque<(String, Vec<f32>)>,
    reranks: std::collections::VecDeque<(RerankKey, Vec<(usize, f32)>)>,
}

#[derive(Debug, PartialEq, Eq)]
struct RerankKey {
    query: String,
    docs_hash: u64,
    docs_len: usize,
    k: usize,
}

impl RerankKey {
    fn new(query: &str, docs: &[String], k: usize) -> Self {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        docs.hash(&mut h);
        Self {
            query: query.to_string(),
            docs_hash: h.finish(),
            docs_len: docs.len(),
            k,
        }
    }
}

/// The kept answer for `key`, moved to the newest end.
fn memo_get<K: PartialEq, V: Clone>(
    list: &mut std::collections::VecDeque<(K, V)>,
    key: &K,
) -> Option<V> {
    let at = list.iter().position(|(k, _)| k == key)?;
    let entry = list.remove(at)?;
    let value = entry.1.clone();
    list.push_back(entry);
    Some(value)
}

/// Keep `value` for `key` as the newest answer, dropping the oldest past
/// [`MEMO_ENTRIES`].
fn memo_put<K: PartialEq, V>(list: &mut std::collections::VecDeque<(K, V)>, key: K, value: V) {
    if let Some(at) = list.iter().position(|(k, _)| *k == key) {
        list.remove(at);
    }
    list.push_back((key, value));
    while list.len() > MEMO_ENTRIES {
        list.pop_front();
    }
}

impl MemoEncoder {
    fn new(inner: std::sync::Arc<dyn nscore::TextEncoder>) -> Self {
        Self {
            inner,
            memo: Default::default(),
        }
    }

    /// The lock is never held across an await. A panic while it was held
    /// leaves at worst a stale list, which is still a valid one.
    fn memo(&self) -> std::sync::MutexGuard<'_, Memo> {
        self.memo
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl nscore::TextEncoder for MemoEncoder {
    fn model(&self) -> &str {
        self.inner.model()
    }

    async fn embed(&self, texts: &[String], kind: &str) -> Result<Vec<Vec<f32>>, StoreError> {
        let [text] = texts else {
            return self.inner.embed(texts, kind).await;
        };
        if kind != "query" {
            return self.inner.embed(texts, kind).await;
        }
        let kept = memo_get(&mut self.memo().queries, text);
        if let Some(v) = kept {
            return Ok(vec![v]);
        }
        let out = self.inner.embed(texts, kind).await?;
        if let [v] = out.as_slice() {
            if !v.is_empty() {
                memo_put(&mut self.memo().queries, text.clone(), v.clone());
            }
        }
        Ok(out)
    }

    async fn rerank(
        &self,
        query: &str,
        docs: &[String],
        k: usize,
    ) -> Result<Vec<(usize, f32)>, StoreError> {
        let key = RerankKey::new(query, docs, k);
        let kept = memo_get(&mut self.memo().reranks, &key);
        if let Some(ranked) = kept {
            return Ok(ranked);
        }
        let out = self.inner.rerank(query, docs, k).await?;
        memo_put(&mut self.memo().reranks, key, out.clone());
        Ok(out)
    }
}

/// What a digest is embedded as: the same three fields its FTS index covers,
/// and nothing else. Not the JSON — an index over a blob also matches on
/// field names, and a vector over one would put two digests near each other
/// for sharing a schema.
fn digest_text(topic: &str, established_json: &str, open_json: &str) -> String {
    let list = |j: &str| {
        serde_json::from_str::<Vec<String>>(j)
            .unwrap_or_default()
            .join("; ")
    };
    format!("{topic}. {} {}", list(established_json), list(open_json))
        .trim()
        .to_string()
}

/// What a fact is embedded as (M11 T1.1): `key + " " + value`, with the key's
/// separators opened out.
///
/// The same text `lexical_rank` builds its haystack from, deliberately: the
/// two arms of a hybrid search have to be searching the same thing, or the
/// fusion is comparing a ranking over one document with a ranking over
/// another. The dots and underscores come out because `user.prefs.lang` is
/// one token to an embedder and three words to a person, and the person's
/// reading is the one a paraphrase is written in.
fn fact_text(key: &str, value: &serde_json::Value) -> String {
    let value = match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    format!("{} {}", key.replace(['.', '_', '-'], " "), value)
        .trim()
        .to_string()
}

fn turn_text(kind_json: &str) -> Option<(&'static str, String)> {
    match serde_json::from_str::<nscore::EventKind>(kind_json).ok()? {
        nscore::EventKind::UserSaid { text } => Some(("user", text)),
        nscore::EventKind::Replied { text } => Some(("bot", text)),
        _ => None,
    }
}

fn io_err(e: impl std::fmt::Display) -> StoreError {
    StoreError::Io(e.to_string())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex32(s: &str) -> Result<[u8; 32], StoreError> {
    if s.len() != 64 {
        return Err(StoreError::Io("hash must be 64 hex chars".into()));
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(io_err)?;
    }
    Ok(out)
}

fn trust_str(t: Trust) -> &'static str {
    match t {
        Trust::External => "External",
        Trust::System => "System",
        Trust::User => "User",
    }
}

fn parse_trust(s: &str) -> Trust {
    match s {
        "External" => Trust::External,
        "User" => Trust::User,
        _ => Trust::System,
    }
}

const FACT_COLUMNS: &str =
    "scope, key, valid_from, valid_to, state, value_json, confidence, uses, \
                            last_validated, prov_json, trust, last_used, exposures, credits";

fn row_to_fact(r: &rusqlite::Row<'_>) -> rusqlite::Result<Fact> {
    let value_json: String = r.get(5)?;
    let prov_json: String = r.get(9)?;
    let state: String = r.get(4)?;
    let trust: String = r.get(10)?;
    Ok(Fact {
        scope: r.get(0)?,
        key: r.get(1)?,
        valid_from: Timestamp(r.get::<_, u64>(2)?),
        valid_to: r.get::<_, Option<u64>>(3)?.map(Timestamp),
        state: FactState::parse(&state).unwrap_or_default(),
        value: serde_json::from_str(&value_json).unwrap_or(serde_json::Value::Null),
        confidence: r.get::<_, f64>(6)? as f32,
        uses: r.get(7)?,
        last_validated: Timestamp(r.get::<_, u64>(8)?),
        prov: serde_json::from_str(&prov_json).unwrap_or(nscore::Provenance::Residual),
        trust: parse_trust(&trust),
        last_used: Timestamp(r.get::<_, u64>(11)?),
        exposures: r.get(12)?,
        credits: r.get(13)?,
    })
}

/// Digest columns in `row_to_digest` order, qualified with the `d` alias
/// every digest query gives the base table: the FTS index repeats `topic`,
/// `established_json` and `open_json`, so an unqualified list is ambiguous
/// in the join `search_digests` makes.
const DIGEST_COLUMNS: &str = "d.session_id, d.scope, d.topic, d.established_json, d.open_json, \
                              d.trust, d.through_turn, d.rebuilt_from, d.last_turn, d.at";

fn row_to_digest(r: &rusqlite::Row<'_>) -> rusqlite::Result<nscore::SessionDigest> {
    let established: String = r.get(3)?;
    let open: String = r.get(4)?;
    let trust: String = r.get(5)?;
    Ok(nscore::SessionDigest {
        session: SessionId(r.get(0)?),
        scope: r.get(1)?,
        summary: nscore::SessionSummary {
            topic: r.get(2)?,
            established: serde_json::from_str(&established).unwrap_or_default(),
            open: serde_json::from_str(&open).unwrap_or_default(),
            trust: parse_trust(&trust),
            through_turn: r.get(6)?,
            rebuilt_from: r.get(7)?,
        },
        last_turn: r.get(8)?,
        at: Timestamp(r.get::<_, u64>(9)?),
    })
}

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let mut conn = Connection::open(path).map_err(io_err)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(io_err)?;
        // WhatsApp plan D1: pinned, not left to SQLite's default. With WAL, `FULL` syncs the log
        // at every commit, so a committed write survives a power cut, not only a crash.
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(io_err)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS events (
                 session_id TEXT NOT NULL,
                 id         INTEGER NOT NULL,
                 parent     INTEGER,
                 prev_hash  TEXT NOT NULL,
                 turn       INTEGER NOT NULL,
                 at         INTEGER NOT NULL,
                 kind_json  TEXT NOT NULL,
                 PRIMARY KEY (session_id, id)
             );
             CREATE TABLE IF NOT EXISTS artifacts (
                 id      TEXT PRIMARY KEY,
                 content BLOB NOT NULL
             );",
        )
        .map_err(io_err)?;
        Self::migrate_facts(&conn)?;
        Self::ensure_events_fts(&conn)?;
        Self::ensure_session_digests(&conn)?;
        Self::ensure_embeddings(&conn)?;
        Self::ensure_inbox(&conn)?;
        Self::ensure_conversations(&conn)?;
        Self::ensure_activity(&mut conn)?;
        Ok(Self {
            activation: nscore::Activation::default(),
            encoder: None,
            recall: Recall::default(),
            conn: Mutex::new(conn),
        })
    }

    /// M8 T3.1/T3.2: run the hybrid path with this encoder. Without one the
    /// store behaves exactly as it did before Phase 3 existed.
    ///
    /// The encoder is kept behind [`MemoEncoder`], so a question asked again
    /// is not embedded again and a list reranked again is not sent again.
    pub fn with_encoder(mut self, encoder: std::sync::Arc<dyn nscore::TextEncoder>) -> Self {
        self.encoder = Some(std::sync::Arc::new(MemoEncoder::new(encoder)));
        self
    }

    /// M8 T3.5: `[recall] coarse_k` and `[recall] rerank_budget_ms`.
    pub fn with_recall(mut self, recall: Recall) -> Self {
        self.recall = recall;
        self
    }

    /// M8 T3.1: one vector per embeddable row per model.
    ///
    /// `model` is part of the primary key rather than a column beside it.
    /// That is the whole invalidation rule in one line of DDL: a change of
    /// embedder produces rows that do not collide with the old ones, the
    /// backfill sees every row as unembedded *for the new model*, and a
    /// query embedded by bge-m3 is never compared against a vector e5-small
    /// wrote. Two geometries in one index is the failure that presents as a
    /// retriever quietly getting worse, with nothing in the log to say so.
    ///
    /// `kind` distinguishes an event rowid from a digest rowid, which are
    /// two different tables' counters and would otherwise collide. Digests
    /// are keyed the same way because M10 T3.6 embeds them at write time in
    /// the pass and reads them back by cosine.
    fn ensure_embeddings(conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS embeddings (
                 kind   TEXT    NOT NULL,
                 owner  TEXT    NOT NULL,
                 row_id INTEGER NOT NULL,
                 model  TEXT    NOT NULL,
                 dim    INTEGER NOT NULL,
                 vector BLOB    NOT NULL,
                 PRIMARY KEY (kind, row_id, model)
             );
             CREATE INDEX IF NOT EXISTS embeddings_owner
                 ON embeddings(kind, model, owner);",
        )
        .map_err(io_err)
    }

    /// M9 T3.1/T3.2: rank with the activation prior at this weight.
    ///
    /// `half_life_days` decays the fact term; the turn term's half-life is
    /// [`nscore::RECENCY_HALF_LIFE_TURNS`], a constant, because turns are not
    /// days. `weight = 0.0` is the default and is today's behaviour exactly.
    pub fn with_activation(mut self, weight: f32, half_life_days: f32) -> Self {
        self.activation.weight = weight;
        self.activation.half_life_days = half_life_days;
        self
    }

    /// M6 §7: full-text index over the event log (external-content FTS5 on
    /// `events.kind_json`, kept in sync by an insert trigger; events are
    /// append-only). Built once for a pre-existing log.
    fn ensure_events_fts(conn: &Connection) -> Result<(), StoreError> {
        let existed: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'events_fts'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(io_err)?
            > 0;
        conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS events_fts USING fts5(
                 kind_json, content='events', content_rowid='rowid'
             );
             CREATE TRIGGER IF NOT EXISTS events_fts_ai AFTER INSERT ON events BEGIN
                 INSERT INTO events_fts(rowid, kind_json) VALUES (new.rowid, new.kind_json);
             END;",
        )
        .map_err(io_err)?;
        if !existed {
            conn.execute_batch("INSERT INTO events_fts(events_fts) VALUES('rebuild')")
                .map_err(io_err)?;
        }
        Ok(())
    }

    /// M7 §8: one digest per closed session — its last `SessionSummary`,
    /// filed under the session's scope and made searchable.
    ///
    /// The summary is stored in columns rather than as one JSON blob so the
    /// FTS index can cover the text a reader searches for (topic,
    /// established, open) and nothing else: an index over a blob would also
    /// match on field names and on `trust`, and `trust` has to stay a
    /// queryable value — a digest built from External tool output stays
    /// External (M6 §5.1, the laundering rule).
    ///
    /// `session_id` is the primary key because the trait says writes are
    /// idempotent by session: the consolidator re-digests the same closed
    /// sessions on every run.
    ///
    /// That is also why this table needs more than the insert trigger
    /// `events` gets. `events` is append-only; a digest row is UPDATEd in
    /// place, and an external-content FTS5 index does not follow the update
    /// on its own — the old text would stay in the index and
    /// `search_digests` would keep returning a topic the digest no longer
    /// has. The update trigger deletes the old row from the index (the
    /// `('delete', rowid, …)` form FTS5 requires, which needs the *old*
    /// column values) before inserting the new one; the delete trigger is
    /// the same pairing for a row that goes away, and costs nothing while
    /// nothing deletes.
    fn ensure_session_digests(conn: &Connection) -> Result<(), StoreError> {
        let existed: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master
                 WHERE type = 'table' AND name = 'session_digests_fts'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(io_err)?
            > 0;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_digests (
                 session_id       TEXT PRIMARY KEY,
                 scope            TEXT NOT NULL,
                 topic            TEXT NOT NULL,
                 established_json TEXT NOT NULL,
                 open_json        TEXT NOT NULL,
                 trust            TEXT NOT NULL,
                 through_turn     INTEGER NOT NULL,
                 rebuilt_from     INTEGER NOT NULL,
                 last_turn        INTEGER NOT NULL,
                 at               INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS session_digests_recent
                 ON session_digests(scope, at DESC);
             CREATE VIRTUAL TABLE IF NOT EXISTS session_digests_fts USING fts5(
                 topic, established_json, open_json,
                 content='session_digests', content_rowid='rowid'
             );
             CREATE TRIGGER IF NOT EXISTS session_digests_fts_ai
             AFTER INSERT ON session_digests BEGIN
                 INSERT INTO session_digests_fts(rowid, topic, established_json, open_json)
                 VALUES (new.rowid, new.topic, new.established_json, new.open_json);
             END;
             CREATE TRIGGER IF NOT EXISTS session_digests_fts_au
             AFTER UPDATE ON session_digests BEGIN
                 INSERT INTO session_digests_fts(session_digests_fts, rowid, topic,
                                                 established_json, open_json)
                 VALUES ('delete', old.rowid, old.topic, old.established_json, old.open_json);
                 INSERT INTO session_digests_fts(rowid, topic, established_json, open_json)
                 VALUES (new.rowid, new.topic, new.established_json, new.open_json);
             END;
             CREATE TRIGGER IF NOT EXISTS session_digests_fts_ad
             AFTER DELETE ON session_digests BEGIN
                 INSERT INTO session_digests_fts(session_digests_fts, rowid, topic,
                                                 established_json, open_json)
                 VALUES ('delete', old.rowid, old.topic, old.established_json, old.open_json);
             END;",
        )
        .map_err(io_err)?;
        if !existed {
            conn.execute_batch(
                "INSERT INTO session_digests_fts(session_digests_fts) VALUES('rebuild')",
            )
            .map_err(io_err)?;
        }
        Ok(())
    }

    /// M6 §6.1: facts are versioned by `(scope, key, valid_from)`. A pre-M6
    /// `facts(key PRIMARY KEY, …)` table is carried over as one `current`
    /// version per key in the `global` scope, `valid_from = last_validated`.
    fn migrate_facts(conn: &Connection) -> Result<(), StoreError> {
        let has_facts: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'facts'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map_err(io_err)?
            > 0;
        let versioned = if has_facts {
            let mut stmt = conn.prepare("PRAGMA table_info(facts)").map_err(io_err)?;
            let cols: Vec<String> = stmt
                .query_map([], |r| r.get::<_, String>(1))
                .map_err(io_err)?
                .collect::<Result<_, _>>()
                .map_err(io_err)?;
            cols.iter().any(|c| c == "scope")
        } else {
            false
        };
        if has_facts && !versioned {
            conn.execute_batch("ALTER TABLE facts RENAME TO facts_v1")
                .map_err(io_err)?;
        }
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS facts (
                 scope          TEXT NOT NULL DEFAULT 'global',
                 key            TEXT NOT NULL,
                 valid_from     INTEGER NOT NULL,
                 valid_to       INTEGER,
                 state          TEXT NOT NULL DEFAULT 'current',
                 value_json     TEXT NOT NULL,
                 confidence     REAL NOT NULL,
                 uses           INTEGER NOT NULL,
                 last_validated INTEGER NOT NULL,
                 prov_json      TEXT NOT NULL,
                 trust          TEXT NOT NULL DEFAULT 'System',
                 last_used      INTEGER NOT NULL DEFAULT 0,
                 exposures      INTEGER NOT NULL DEFAULT 0,
                 credits        INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (scope, key, valid_from)
             );
             CREATE INDEX IF NOT EXISTS facts_current ON facts(scope, state, key);",
        )
        .map_err(io_err)?;
        if has_facts && !versioned {
            conn.execute_batch(
                "INSERT INTO facts (scope, key, valid_from, valid_to, state, value_json, confidence,
                                    uses, last_validated, prov_json, trust, last_used)
                 SELECT 'global', key, last_validated, NULL, 'current', value_json, confidence,
                        uses, last_validated, prov_json, 'System', last_validated
                 FROM facts_v1;
                 DROP TABLE facts_v1;",
            )
            .map_err(io_err)?;
        }
        // M9 T4.1: a database written before the fitness counters existed has
        // the versioned table but not the two columns. Same `table_info`
        // sniff, one `ADD COLUMN` each — there is no `user_version` here, and
        // `NOT NULL DEFAULT 0` is what makes "a pre-M9 database opens and
        // reports 0/0" true of every row already in it.
        let mut stmt = conn.prepare("PRAGMA table_info(facts)").map_err(io_err)?;
        let cols: Vec<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .map_err(io_err)?
            .collect::<Result<_, _>>()
            .map_err(io_err)?;
        drop(stmt);
        for col in ["exposures", "credits"] {
            if !cols.iter().any(|c| c == col) {
                conn.execute_batch(&format!(
                    "ALTER TABLE facts ADD COLUMN {col} INTEGER NOT NULL DEFAULT 0"
                ))
                .map_err(io_err)?;
            }
        }
        Ok(())
    }

    /// bm25's candidate rowids for `query`, best first — the same index and
    /// the same filter `search_turns_in` reads, without the rescoring and
    /// without building a `TurnHit`.
    ///
    /// Separate from `search_turns_in` on purpose: fusion needs a *key*, and
    /// a `TurnHit` has none — two lines of the same session can carry the
    /// same text. The rowid is the key both arms already agree on.
    async fn lexical_rows(
        &self,
        sessions: &[SessionId],
        query: &str,
        limit: usize,
    ) -> Result<Vec<i64>, StoreError> {
        let Some(expr) = fts_query(query) else {
            return Ok(vec![]);
        };
        let placeholders = (2..2 + sessions.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let limit_param = sessions.len() + 2;
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT e.rowid, bm25(events_fts) AS score
                 FROM events_fts JOIN events e ON e.rowid = events_fts.rowid
                 WHERE events_fts MATCH ?1 AND e.session_id IN ({placeholders})
                   AND (e.kind_json LIKE '{{\"type\":\"UserSaid\"%'
                        OR e.kind_json LIKE '{{\"type\":\"Replied\"%')
                 ORDER BY score, e.turn DESC LIMIT ?{limit_param}"
            ))
            .map_err(io_err)?;
        let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(sessions.len() + 2);
        params.push(expr.into());
        params.extend(sessions.iter().map(|s| s.0.clone().into()));
        params.push((limit as i64).into());
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params), |r| r.get::<_, i64>(0))
            .map_err(io_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(io_err)
    }

    /// Every stored turn vector for these sessions and this model, with the
    /// line it belongs to.
    ///
    /// A full scan of the sessions' vectors rather than an ANN index, and
    /// deliberately so: `recall_sessions` is 3, a session is hundreds of
    /// lines, and a dot product over a thousand 1024-dim vectors is under a
    /// millisecond — an index here would be a dependency bought to make the
    /// cheap half of a 509 ms round trip cheaper. When a scope grows to where
    /// this shows up beside `/rerank`, that is the measurement that justifies
    /// one.
    async fn turn_vectors(
        &self,
        sessions: &[SessionId],
        model: &str,
    ) -> Result<Vec<TurnVector>, StoreError> {
        if sessions.is_empty() {
            return Ok(vec![]);
        }
        let placeholders = (2..2 + sessions.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT e.rowid, e.session_id, e.turn, e.kind_json, em.vector
                 FROM embeddings em JOIN events e ON e.rowid = em.row_id
                 WHERE em.kind = 'turn' AND em.model = ?1
                   AND e.session_id IN ({placeholders})"
            ))
            .map_err(io_err)?;
        let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(sessions.len() + 1);
        params.push(model.to_string().into());
        params.extend(sessions.iter().map(|s| s.0.clone().into()));
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params), |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, u32>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                ))
            })
            .map_err(io_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (rowid, session_id, turn, kind_json, blob) = row.map_err(io_err)?;
            if let Some((speaker, text)) = turn_text(&kind_json) {
                out.push(TurnVector {
                    row: rowid,
                    session: SessionId(session_id),
                    turn,
                    speaker,
                    text,
                    vector: blob_vector(&blob),
                });
            }
        }
        Ok(out)
    }

    /// Every stored fact vector for this scope and this model, with the fact
    /// it belongs to (M11 T1.1).
    ///
    /// Joined back to `facts` by rowid and filtered to the live versions, so
    /// a superseded value whose vector is still in the table cannot be
    /// retrieved: the embeddings table is a cache over the current facts, not
    /// a second history of them. The full scan is `turn_vectors`' bargain for
    /// the same reason — a scope holds tens of facts, and a dot product over
    /// tens of 1024-dim vectors is noise beside the `/rerank` round trip.
    async fn fact_vectors(
        &self,
        scope: &str,
        model: &str,
    ) -> Result<Vec<(Fact, Vec<f32>)>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {FACT_COLUMNS}, em.vector
                 FROM embeddings em JOIN facts f ON f.rowid = em.row_id
                 WHERE em.kind = 'fact' AND em.model = ?1 AND em.owner = ?2
                   AND f.scope = ?2 AND f.state IN ('current', 'cold')"
            ))
            .map_err(io_err)?;
        let rows = stmt
            .query_map(rusqlite::params![model, scope], |r| {
                Ok((row_to_fact(r)?, r.get::<_, Vec<u8>>(14)?))
            })
            .map_err(io_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (fact, blob) = row.map_err(io_err)?;
            out.push((fact, blob_vector(&blob)));
        }
        Ok(out)
    }

    /// The hybrid facts arm (M11 T1.1), shaped exactly like [`Self::hybrid_hits`]:
    /// `lexical_rank` candidates ∪ cosine candidates, fused by rank with
    /// `rrf_fuse`, reranked by the cross-encoder over the union, truncated to
    /// `k`. `Ok(None)` is "nothing to add"; every failure is an `Err` the
    /// caller turns back into the lexical list.
    ///
    /// The fusion key is `(key, valid_from)` rather than the rowid, because
    /// that is the pair the *facts* table calls a version and the pair
    /// `lexical_rank` can produce without a second query. The rowid is still
    /// what the embeddings table is keyed by — it has to be, the PK is
    /// `(kind, row_id, model)` and only a rowid is unique across scopes.
    async fn hybrid_fact_hits(
        &self,
        enc: &std::sync::Arc<dyn nscore::TextEncoder>,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Option<Vec<Fact>>, StoreError> {
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(self.recall.rerank_budget_ms);

        let stored = self.fact_vectors(scope, enc.model()).await?;
        if stored.is_empty() {
            return Ok(None);
        }
        let coarse = self.recall.coarse_k.max(k);
        let current = self.facts(scope, "").await?;
        let key_of = |f: &Fact| (f.key.clone(), f.valid_from.0);
        let lexical: Vec<(String, u64)> = nscore::lexical_rank(
            &current,
            query,
            coarse,
            nscore::Activation {
                now: Timestamp(nscore::now_ms()),
                ..self.activation
            },
        )
        .iter()
        .map(key_of)
        .collect();

        let q = {
            let (enc, texts) = (enc.clone(), vec![query.to_string()]);
            within(deadline, "fact recall embed", async move {
                enc.embed(&texts, "query").await
            })
            .await?
        };
        let q = q.into_iter().next().unwrap_or_default();

        let mut scored: Vec<((String, u64), f32)> = stored
            .iter()
            .filter_map(|(f, v)| nscore::cosine(&q, v).map(|c| (key_of(f), c)))
            .collect();
        // A dimension mismatch on every row is a model change the primary key
        // should have prevented; no vector arm rather than a ranking over
        // nothing.
        if scored.is_empty() {
            return Ok(None);
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let vector: Vec<(String, u64)> =
            scored.into_iter().take(coarse).map(|(id, _)| id).collect();

        // Rank, never score (M8 §6). A token count and a cosine live on
        // unrelated scales; the fusion only ever reads positions.
        let fused: Vec<(String, u64)> = nscore::rrf_fuse(&[lexical, vector])
            .into_iter()
            .take(coarse)
            .collect();
        let by_id: std::collections::HashMap<(String, u64), &Fact> =
            stored.iter().map(|(f, _)| (key_of(f), f)).collect();
        let rows: Vec<&Fact> = fused
            .iter()
            .filter_map(|id| by_id.get(id).copied())
            .collect();
        if rows.is_empty() {
            return Ok(None);
        }

        let docs: Vec<String> = rows.iter().map(|f| fact_text(&f.key, &f.value)).collect();
        let ranked = {
            let (enc, query) = (enc.clone(), query.to_string());
            within(deadline, "fact recall rerank", async move {
                enc.rerank(&query, &docs, k).await
            })
            .await?
        };
        Ok(Some(
            ranked
                .into_iter()
                .take(k)
                .filter_map(|(i, _)| rows.get(i).map(|f| (*f).clone()))
                .collect(),
        ))
    }

    /// The hybrid arm (M8 T3.2). `Ok(None)` means "nothing to add" — no
    /// vectors for this model — and every failure, the latency budget
    /// included, is an `Err` the caller turns back into the lexical list.
    async fn hybrid_hits(
        &self,
        enc: &std::sync::Arc<dyn nscore::TextEncoder>,
        sessions: &[SessionId],
        query: &str,
        k: usize,
    ) -> Result<Option<Vec<nscore::TurnHit>>, StoreError> {
        let deadline = tokio::time::Instant::now()
            + std::time::Duration::from_millis(self.recall.rerank_budget_ms);

        let stored = self.turn_vectors(sessions, enc.model()).await?;
        if stored.is_empty() {
            return Ok(None);
        }
        let coarse = self.recall.coarse_k.max(k);
        let lexical = self.lexical_rows(sessions, query, coarse).await?;

        let q = {
            let (enc, texts) = (enc.clone(), vec![query.to_string()]);
            within(deadline, "recall embed", async move {
                enc.embed(&texts, "query").await
            })
            .await?
        };
        let q = q.into_iter().next().unwrap_or_default();

        let mut scored: Vec<(i64, f32)> = stored
            .iter()
            .filter_map(|t| nscore::cosine(&q, &t.vector).map(|c| (t.row, c)))
            .collect();
        // A dimension mismatch on every row is a model change the primary key
        // should have prevented; treat it as "no vector arm" rather than as a
        // ranking over nothing.
        if scored.is_empty() {
            return Ok(None);
        }
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let vector: Vec<i64> = scored.iter().take(coarse).map(|(r, _)| *r).collect();

        // Rank, never score (M8 §6): bm25 and a cosine live on unrelated
        // scales, and the cosine's own range is too compressed to threshold.
        let fused: Vec<i64> = nscore::rrf_fuse(&[lexical, vector])
            .into_iter()
            .take(coarse)
            .collect();
        let by_row: std::collections::HashMap<i64, &TurnVector> =
            stored.iter().map(|t| (t.row, t)).collect();
        let rows: Vec<&TurnVector> = fused
            .iter()
            .filter_map(|r| by_row.get(r).copied())
            .collect();
        if rows.is_empty() {
            return Ok(None);
        }

        let docs: Vec<String> = rows.iter().map(|t| t.text.clone()).collect();
        let ranked = {
            let (enc, query) = (enc.clone(), query.to_string());
            within(deadline, "recall rerank", async move {
                enc.rerank(&query, &docs, k).await
            })
            .await?
        };
        Ok(Some(
            ranked
                .into_iter()
                .take(k)
                .filter_map(|(i, score)| {
                    rows.get(i).map(|t| nscore::TurnHit {
                        session: t.session.clone(),
                        turn: t.turn,
                        speaker: t.speaker,
                        text: t.text.clone(),
                        score: score as f64,
                    })
                })
                .collect(),
        ))
    }
}

/// What a write did to the text a fact's vector is made from.
///
/// A fact is embedded as `fact_text(key, value)`, so a write that moves only
/// a counter, a timestamp or the state leaves the vector right as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FactText {
    /// A new version, or a write in place with another value.
    Changed,
    /// A write in place with the same value.
    Unchanged,
}

/// The fact write path's two halves (M11 T1.1), in their own inherent block
/// because a trait impl takes only the trait's own methods.
impl SqliteStore {
    /// The SQL half of `put_fact`, split out so the connection guard is
    /// dropped before anything dials a network.
    ///
    /// The split is the point: `put_fact` is now "write, then embed", and the
    /// embed must not be able to hold the lock or fail the write.
    async fn write_fact(&self, fact: &Fact) -> Result<FactText, StoreError> {
        let conn = self.conn.lock().await;
        let stored_value: Option<String> = conn
            .query_row(
                "SELECT value_json FROM facts WHERE scope = ?1 AND key = ?2 AND valid_from = ?3",
                rusqlite::params![fact.scope, fact.key, fact.valid_from.0],
                |r| r.get(0),
            )
            .optional()
            .map_err(io_err)?;
        let value_json = serde_json::to_string(&fact.value).map_err(io_err)?;
        let prov_json = serde_json::to_string(&fact.prov).map_err(io_err)?;
        if let Some(stored_value) = stored_value {
            // Compared as values, not as strings: a row written by another
            // serializer may order or space its JSON differently.
            let unchanged = serde_json::from_str::<serde_json::Value>(&stored_value)
                .is_ok_and(|v| v == fact.value);
            conn.execute(
                "UPDATE facts SET valid_to = ?4, state = ?5, value_json = ?6, confidence = ?7,
                     uses = ?8, last_validated = ?9, prov_json = ?10, trust = ?11, last_used = ?12,
                     exposures = ?13, credits = ?14
                 WHERE scope = ?1 AND key = ?2 AND valid_from = ?3",
                rusqlite::params![
                    fact.scope,
                    fact.key,
                    fact.valid_from.0,
                    fact.valid_to.map(|t| t.0),
                    fact.state.as_str(),
                    value_json,
                    fact.confidence as f64,
                    fact.uses,
                    fact.last_validated.0,
                    prov_json,
                    trust_str(fact.trust),
                    fact.last_used.0,
                    fact.exposures,
                    fact.credits,
                ],
            )
            .map_err(io_err)?;
            return Ok(if unchanged {
                FactText::Unchanged
            } else {
                FactText::Changed
            });
        }
        conn.execute(
            "UPDATE facts SET state = 'superseded', valid_to = ?3
             WHERE scope = ?1 AND key = ?2 AND state IN ('current', 'cold')",
            rusqlite::params![fact.scope, fact.key, fact.valid_from.0],
        )
        .map_err(io_err)?;
        conn.execute(
            &format!(
                "INSERT INTO facts ({FACT_COLUMNS})
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)"
            ),
            rusqlite::params![
                fact.scope,
                fact.key,
                fact.valid_from.0,
                fact.valid_to.map(|t| t.0),
                fact.state.as_str(),
                value_json,
                fact.confidence as f64,
                fact.uses,
                fact.last_validated.0,
                prov_json,
                trust_str(fact.trust),
                fact.last_used.0,
                fact.exposures,
                fact.credits,
            ],
        )
        .map_err(io_err)?;
        Ok(FactText::Changed)
    }

    /// M11 T1.1: one vector for the fact just written, best effort.
    ///
    /// Write time *and* the pass's backfill, not one or the other. The
    /// backfill alone would leave a fact stated this turn invisible to the
    /// vector arm until the next idle pass — the window in which a user is
    /// most likely to ask about it again — and write time alone would lose
    /// every fact written while the service was down. Together, the backfill
    /// is the repair path for whatever this drops, which is why dropping is
    /// allowed: a `?` here would let an unreachable embedder fail a memory
    /// write.
    ///
    /// Only a live version is embedded. A superseded or forgotten row is a
    /// value the engine has stopped believing, and a vector for it would be a
    /// retriever able to return what `facts()` will not.
    ///
    /// A write that left the text as it was sends nothing when the row
    /// already has a vector for this model: counting a use on the five facts
    /// a reply showed is five SQL updates, not five round trips. A row with
    /// no vector for this model — written while the service was down, or
    /// before a change of model — gets one on its next write of any kind.
    ///
    /// Known limit: a write in place with another value whose embedding
    /// fails keeps the old vector, and a later unchanged write does not
    /// replace it. The old vector is kept on purpose, so the fact stays
    /// reachable by the vector arm; a new version is a new row and is not
    /// affected.
    async fn embed_fact(&self, fact: &Fact, text: FactText) {
        let Some(enc) = self.encoder.clone() else {
            return;
        };
        if !matches!(fact.state, FactState::Current | FactState::Cold) {
            return;
        }
        let model = enc.model().to_string();
        let row: Option<(i64, bool)> = {
            let conn = self.conn.lock().await;
            conn.query_row(
                "SELECT f.rowid, EXISTS (
                     SELECT 1 FROM embeddings em
                     WHERE em.kind = 'fact' AND em.row_id = f.rowid AND em.model = ?4)
                 FROM facts f WHERE f.scope = ?1 AND f.key = ?2 AND f.valid_from = ?3",
                rusqlite::params![fact.scope, fact.key, fact.valid_from.0, model],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()
            .flatten()
        };
        let Some((row_id, has_vector)) = row else {
            return;
        };
        if text == FactText::Unchanged && has_vector {
            return;
        }
        let text = fact_text(&fact.key, &fact.value);
        let Ok(vectors) = enc.embed(&[text], "passage").await else {
            return;
        };
        let Some(v) = vectors.into_iter().next().filter(|v| !v.is_empty()) else {
            return;
        };
        let conn = self.conn.lock().await;
        let _ = conn.execute(
            "INSERT OR REPLACE INTO embeddings (kind, owner, row_id, model, dim, vector)
             VALUES ('fact', ?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![fact.scope, row_id, model, v.len() as i64, vector_blob(&v)],
        );
    }
}

/// FTS5 MATCH expression: each 3+ char token quoted, OR-joined. None when
/// nothing is worth matching.
fn fts_query(query: &str) -> Option<String> {
    let tokens = nscore::query_tokens(query);
    if tokens.is_empty() {
        return None;
    }
    Some(
        tokens
            .iter()
            .map(|t| format!("\"{}\"", t.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

#[async_trait]
impl MemoryStore for SqliteStore {
    async fn append(&self, session: &SessionId, events: &[Event]) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().await;
        // WhatsApp plan D1: one transaction, so a turn's events are stored together or not at
        // all; a crash or a failed insert never leaves half a turn. Dropped without a commit, it
        // rolls back.
        let tx = conn.transaction().map_err(io_err)?;
        // Page plan P2: the activity tables are kept in this transaction, so
        // a turn and its activity are saved together or not at all.
        activity::before_append(&tx)?;
        let max_id: Option<u64> = tx
            .query_row(
                "SELECT MAX(id) FROM events WHERE session_id = ?1",
                [&session.0],
                |r| r.get(0),
            )
            .map_err(io_err)?;
        let floor = max_id.unwrap_or(0);
        let new: Vec<&Event> = events.iter().filter(|e| e.id.0 > floor).collect();
        for e in new.iter().copied() {
            tx.execute(
                "INSERT INTO events (session_id, id, parent, prev_hash, turn, at, kind_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    session.0,
                    e.id.0,
                    e.parent.map(|p| p.0),
                    hex(&e.prev_hash),
                    e.turn,
                    e.at.0,
                    serde_json::to_string(&e.kind).map_err(io_err)?,
                ],
            )
            .map_err(io_err)?;
        }
        activity::after_append(&tx, session, &new, floor)?;
        tx.commit().map_err(io_err)
    }

    async fn load(&self, session: &SessionId) -> Result<Vec<Event>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(
                "SELECT id, parent, prev_hash, turn, at, kind_json
                 FROM events WHERE session_id = ?1 ORDER BY id",
            )
            .map_err(io_err)?;
        let rows = stmt
            .query_map([&session.0], |r| {
                Ok((
                    r.get::<_, u64>(0)?,
                    r.get::<_, Option<u64>>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, u32>(3)?,
                    r.get::<_, u64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })
            .map_err(io_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, parent, prev_hash, turn, at, kind_json) = row.map_err(io_err)?;
            out.push(Event {
                id: EventId(id),
                parent: parent.map(EventId),
                prev_hash: unhex32(&prev_hash)?,
                turn,
                at: Timestamp(at),
                kind: serde_json::from_str(&kind_json).map_err(io_err)?,
            });
        }
        Ok(out)
    }

    async fn search_turns(
        &self,
        session: &SessionId,
        query: &str,
        k: usize,
    ) -> Result<Vec<nscore::TurnHit>, StoreError> {
        // One session is the one-element case of the same query; keeping a
        // second copy of the FTS statement is how the two would drift.
        self.search_turns_in(std::slice::from_ref(session), query, k)
            .await
    }

    /// One FTS5 query with an `IN` list, not one query per session. Recall
    /// runs on the hot path and M7 §8 has it search `recall_sessions` + 1
    /// sessions on every `Deep` turn; the trait's default would prepare a
    /// statement and walk the index once per session, which is the cost that
    /// would make cross-session recall not worth turning on.
    async fn search_turns_in(
        &self,
        sessions: &[SessionId],
        query: &str,
        k: usize,
    ) -> Result<Vec<nscore::TurnHit>, StoreError> {
        let Some(expr) = fts_query(query) else {
            return Ok(vec![]);
        };
        if k == 0 || sessions.is_empty() {
            return Ok(vec![]);
        }
        // ?1 is the MATCH expression, ?2..=?n+1 the sessions, ?n+2 the limit.
        let placeholders = (2..2 + sessions.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        let limit_param = sessions.len() + 2;
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT e.session_id, e.turn, e.kind_json, bm25(events_fts) AS score
                 FROM events_fts JOIN events e ON e.rowid = events_fts.rowid
                 WHERE events_fts MATCH ?1 AND e.session_id IN ({placeholders})
                   AND (e.kind_json LIKE '{{\"type\":\"UserSaid\"%'
                        OR e.kind_json LIKE '{{\"type\":\"Replied\"%')
                 ORDER BY score, e.turn DESC LIMIT ?{limit_param}"
            ))
            .map_err(io_err)?;
        let mut params: Vec<rusqlite::types::Value> = Vec::with_capacity(sessions.len() + 2);
        params.push(expr.into());
        params.extend(sessions.iter().map(|s| s.0.clone().into()));
        // M9 T3.2: more candidates than `k`, because rescoring only the top
        // `k` could reorder them but never lift a recent line from below the
        // cut. `rescore_by_recency` does the truncation.
        params.push((nscore::recency_candidates(k) as i64).into());
        let rows = stmt
            .query_map(rusqlite::params_from_iter(params), |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, u32>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, f64>(3)?,
                ))
            })
            .map_err(io_err)?;
        let mut out = Vec::new();
        for row in rows {
            let (session_id, turn, kind_json, score) = row.map_err(io_err)?;
            let kind: nscore::EventKind = serde_json::from_str(&kind_json).map_err(io_err)?;
            let (speaker, text) = match kind {
                nscore::EventKind::UserSaid { text } => ("user", text),
                nscore::EventKind::Replied { text } => ("bot", text),
                _ => continue,
            };
            out.push(nscore::TurnHit {
                session: SessionId(session_id),
                turn,
                speaker,
                text,
                // bm25 is negative, lower = better; flip so higher is better.
                score: -score,
            });
        }
        // Post-hoc, over bm25's ranking rather than inside it: FTS5 has no
        // hook for a per-row term, and a recency boost expressed as a MATCH
        // expression would be a second ranker to keep in step with the
        // first. Across sessions the anchor is the newest *matching* turn in
        // the whole candidate set — turn numbers are per session, so this
        // favours the longer conversation; the knob is 0 until a suite says
        // otherwise (M9 T3.2, T3.3).
        nscore::rescore_by_recency(&mut out, self.activation.weight, k);
        Ok(out)
    }

    /// M8 T3.2. The lexical list is computed **first and kept**, and every
    /// path that is not a complete hybrid success returns it untouched: no
    /// encoder, no stored vectors, a service that will not answer, a
    /// dimension change, or a round trip that ran past
    /// `[recall] rerank_budget_ms`. Same order, same count — the fallback is
    /// not a degraded hybrid, it is today's result.
    async fn search_turns_hybrid(
        &self,
        sessions: &[SessionId],
        query: &str,
        k: usize,
    ) -> Result<Vec<nscore::TurnHit>, StoreError> {
        let lexical = self.search_turns_in(sessions, query, k).await?;
        let Some(enc) = self.encoder.clone() else {
            return Ok(lexical);
        };
        if k == 0 || sessions.is_empty() {
            return Ok(lexical);
        }
        match self.hybrid_hits(&enc, sessions, query, k).await {
            Ok(Some(hits)) if !hits.is_empty() => Ok(hits),
            // Both the "nothing stored" and the "service said no" branches
            // land here, and both mean the same thing to a caller: the
            // lexical answer is the answer.
            _ => Ok(lexical),
        }
    }

    /// M8 T3.1: embed the next `limit` rows that have no vector for the
    /// current model, turns and digests both, and say how many were done.
    ///
    /// One batch, one `/embed` call. Resumable by construction — the "not
    /// embedded yet" set is a `LEFT JOIN … IS NULL` against
    /// `(kind, row_id, model)`, so a second run over the same log selects
    /// nothing and returns 0 without dialling the service at all.
    async fn backfill_embeddings(&self, limit: usize) -> Result<usize, StoreError> {
        let Some(enc) = self.encoder.clone() else {
            return Ok(0);
        };
        if limit == 0 {
            return Ok(0);
        }
        let model = enc.model().to_string();
        // (kind, owner, row_id, text)
        let mut pending: Vec<(&'static str, String, i64, String)> = Vec::new();
        {
            let conn = self.conn.lock().await;
            let mut stmt = conn
                .prepare(
                    "SELECT e.rowid, e.session_id, e.kind_json FROM events e
                     LEFT JOIN embeddings em
                       ON em.kind = 'turn' AND em.row_id = e.rowid AND em.model = ?1
                     WHERE em.row_id IS NULL
                       AND (e.kind_json LIKE '{\"type\":\"UserSaid\"%'
                            OR e.kind_json LIKE '{\"type\":\"Replied\"%')
                     ORDER BY e.rowid LIMIT ?2",
                )
                .map_err(io_err)?;
            let rows = stmt
                .query_map(rusqlite::params![model, limit as i64], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .map_err(io_err)?;
            for row in rows {
                let (rowid, session_id, kind_json) = row.map_err(io_err)?;
                if let Some((_, text)) = turn_text(&kind_json) {
                    pending.push(("turn", session_id, rowid, text));
                }
            }
            let room = limit.saturating_sub(pending.len());
            if room > 0 {
                let mut stmt = conn
                    .prepare(
                        "SELECT d.rowid, d.session_id, d.topic, d.established_json, d.open_json
                         FROM session_digests d
                         LEFT JOIN embeddings em
                           ON em.kind = 'digest' AND em.row_id = d.rowid AND em.model = ?1
                         WHERE em.row_id IS NULL ORDER BY d.rowid LIMIT ?2",
                    )
                    .map_err(io_err)?;
                let rows = stmt
                    .query_map(rusqlite::params![model, room as i64], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    })
                    .map_err(io_err)?;
                for row in rows {
                    let (rowid, session_id, topic, established, open) = row.map_err(io_err)?;
                    pending.push((
                        "digest",
                        session_id,
                        rowid,
                        digest_text(&topic, &established, &open),
                    ));
                }
            }
            // M11 T1.1: the same three lines for facts. `owner` is the scope
            // and `row_id` the facts rowid — the composite key
            // `(scope, key, valid_from)` cannot serve, because the embeddings
            // PK is `(kind, row_id, model)` and takes one integer. The rowid
            // is also what supersession already moves: a new version is a new
            // row and so a new, unembedded `row_id`, and the old row's vector
            // stops being reachable the moment `fact_vectors` filters on
            // `state IN ('current', 'cold')`.
            let room = limit.saturating_sub(pending.len());
            if room > 0 {
                let mut stmt = conn
                    .prepare(
                        "SELECT f.rowid, f.scope, f.key, f.value_json FROM facts f
                         LEFT JOIN embeddings em
                           ON em.kind = 'fact' AND em.row_id = f.rowid AND em.model = ?1
                         WHERE em.row_id IS NULL AND f.state IN ('current', 'cold')
                         ORDER BY f.rowid LIMIT ?2",
                    )
                    .map_err(io_err)?;
                let rows = stmt
                    .query_map(rusqlite::params![model, room as i64], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                    .map_err(io_err)?;
                for row in rows {
                    let (rowid, scope, key, value_json) = row.map_err(io_err)?;
                    let value: serde_json::Value =
                        serde_json::from_str(&value_json).unwrap_or(serde_json::Value::Null);
                    pending.push(("fact", scope, rowid, fact_text(&key, &value)));
                }
            }
        }
        if pending.is_empty() {
            return Ok(0);
        }
        // The guard is dropped above: an embedding is a network round trip,
        // and holding the connection across it would make every other reader
        // of this store wait on the service.
        let texts: Vec<String> = pending.iter().map(|p| p.3.clone()).collect();
        let vectors = enc.embed(&texts, "passage").await?;
        if vectors.len() != pending.len() {
            return Err(StoreError::Io(format!(
                "/embed returned {} vectors for {} texts",
                vectors.len(),
                pending.len()
            )));
        }
        let conn = self.conn.lock().await;
        let mut done = 0usize;
        for ((kind, owner, row_id, _), v) in pending.iter().zip(vectors) {
            if v.is_empty() {
                continue;
            }
            conn.execute(
                "INSERT OR REPLACE INTO embeddings (kind, owner, row_id, model, dim, vector)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![kind, owner, row_id, model, v.len() as i64, vector_blob(&v)],
            )
            .map_err(io_err)?;
            done += 1;
        }
        Ok(done)
    }

    /// M10 T3.6: the digests of `scope` nearest `query` by cosine over the
    /// vectors the backfill wrote for them. Empty without an encoder or
    /// without stored digest vectors — an exemplars step that did not happen.
    async fn nearest_digests(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<nscore::SessionDigest>, StoreError> {
        let Some(enc) = self.encoder.clone() else {
            return Ok(vec![]);
        };
        if k == 0 {
            return Ok(vec![]);
        }
        let mut stored: Vec<(i64, Vec<f32>)> = Vec::new();
        {
            let conn = self.conn.lock().await;
            let mut stmt = conn
                .prepare(
                    "SELECT d.rowid, em.vector FROM embeddings em
                     JOIN session_digests d ON d.rowid = em.row_id
                     WHERE em.kind = 'digest' AND em.model = ?1 AND d.scope = ?2",
                )
                .map_err(io_err)?;
            let rows = stmt
                .query_map(rusqlite::params![enc.model(), scope], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
                })
                .map_err(io_err)?;
            for row in rows {
                let (rowid, blob) = row.map_err(io_err)?;
                stored.push((rowid, blob_vector(&blob)));
            }
        }
        if stored.is_empty() {
            return Ok(vec![]);
        }
        let q = enc.embed(&[query.to_string()], "query").await?;
        let q = q.into_iter().next().unwrap_or_default();
        let mut scored: Vec<(i64, f32)> = stored
            .iter()
            .filter_map(|(rowid, v)| nscore::cosine(&q, v).map(|c| (*rowid, c)))
            .collect();
        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        let conn = self.conn.lock().await;
        let mut out = Vec::new();
        for (rowid, _) in scored.into_iter().take(k) {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {DIGEST_COLUMNS} FROM session_digests d WHERE d.rowid = ?1"
                ))
                .map_err(io_err)?;
            if let Some(d) = stmt
                .query_row([rowid], row_to_digest)
                .optional()
                .map_err(io_err)?
            {
                out.push(d);
            }
        }
        Ok(out)
    }

    async fn put_session_digest(&self, digest: &nscore::SessionDigest) -> Result<(), StoreError> {
        let established = serde_json::to_string(&digest.summary.established).map_err(io_err)?;
        let open = serde_json::to_string(&digest.summary.open).map_err(io_err)?;
        let conn = self.conn.lock().await;
        // Upsert, not `INSERT OR REPLACE`: REPLACE deletes the conflicting
        // row to make room, and SQLite fires delete triggers for that delete
        // only when `recursive_triggers` is on — it is off by default here,
        // so the old row's text would survive in `session_digests_fts` and a
        // stale topic would keep matching. `ON CONFLICT DO UPDATE` runs the
        // update trigger, which does the FTS delete explicitly.
        conn.execute(
            "INSERT INTO session_digests (session_id, scope, topic, established_json, open_json,
                                          trust, through_turn, rebuilt_from, last_turn, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT(session_id) DO UPDATE SET
                 scope = excluded.scope, topic = excluded.topic,
                 established_json = excluded.established_json,
                 open_json = excluded.open_json, trust = excluded.trust,
                 through_turn = excluded.through_turn, rebuilt_from = excluded.rebuilt_from,
                 last_turn = excluded.last_turn, at = excluded.at",
            rusqlite::params![
                digest.session.0,
                digest.scope,
                digest.summary.topic,
                established,
                open,
                trust_str(digest.summary.trust),
                digest.summary.through_turn,
                digest.summary.rebuilt_from,
                digest.last_turn,
                digest.at.0,
            ],
        )
        .map_err(io_err)?;
        // M10 T3.6: a re-digested session is a new text, so its vector is
        // stale. Dropping it is what puts the row back into the backfill's
        // "not embedded yet" set — the same reason the update trigger above
        // deletes from the FTS index rather than leaving the old topic in it.
        conn.execute(
            "DELETE FROM embeddings WHERE kind = 'digest' AND owner = ?1",
            [&digest.session.0],
        )
        .map_err(io_err)?;
        Ok(())
    }

    async fn session_digests(
        &self,
        scope: &str,
        limit: usize,
    ) -> Result<Vec<nscore::SessionDigest>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {DIGEST_COLUMNS} FROM session_digests d WHERE d.scope = ?1
                 ORDER BY d.at DESC, d.session_id DESC LIMIT ?2"
            ))
            .map_err(io_err)?;
        let rows = stmt
            .query_map(rusqlite::params![scope, limit as i64], row_to_digest)
            .map_err(io_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(io_err)
    }

    async fn search_digests(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<nscore::SessionDigest>, StoreError> {
        let Some(expr) = fts_query(query) else {
            return Ok(vec![]);
        };
        if k == 0 {
            return Ok(vec![]);
        }
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {DIGEST_COLUMNS} FROM session_digests_fts
                 JOIN session_digests d ON d.rowid = session_digests_fts.rowid
                 WHERE session_digests_fts MATCH ?1 AND d.scope = ?2
                 ORDER BY bm25(session_digests_fts), d.at DESC LIMIT ?3"
            ))
            .map_err(io_err)?;
        let rows = stmt
            .query_map(rusqlite::params![expr, scope, k as i64], row_to_digest)
            .map_err(io_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(io_err)
    }

    async fn facts(&self, scope: &str, key_prefix: &str) -> Result<Vec<Fact>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {FACT_COLUMNS} FROM facts
                 WHERE scope = ?1 AND state IN ('current', 'cold')
                   AND key >= ?2 AND key < ?2 || x'7F'
                 ORDER BY key"
            ))
            .map_err(io_err)?;
        let rows = stmt
            .query_map(rusqlite::params![scope, key_prefix], row_to_fact)
            .map_err(io_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(io_err)
    }

    async fn fact_history(&self, scope: &str, key: &str) -> Result<Vec<Fact>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {FACT_COLUMNS} FROM facts WHERE scope = ?1 AND key = ?2
                 ORDER BY valid_from DESC"
            ))
            .map_err(io_err)?;
        let rows = stmt
            .query_map(rusqlite::params![scope, key], row_to_fact)
            .map_err(io_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(io_err)
    }

    async fn put_fact(&self, fact: Fact) -> Result<(), StoreError> {
        let text = self.write_fact(&fact).await?;
        // M11 T1.1: the write-time vector, best effort and after the lock is
        // gone. A fact write that failed because the embedder was unreachable
        // would be a memory lost to a retrieval optimisation, so this can
        // only ever add a row — never fail the write, never hold the
        // connection across the round trip. The pass's backfill is what
        // catches whatever this misses, which is what makes it safe to be
        // best effort.
        self.embed_fact(&fact, text).await;
        Ok(())
    }

    /// M9 T4.3, overriding the trait's read-modify-write default: one UPDATE
    /// on the primary key, touching only the two derived columns, so a pass
    /// that rescores every fact costs one statement per fact and cannot
    /// disturb a value, a timestamp or a version.
    async fn set_fact_fitness(
        &self,
        scope: &str,
        key: &str,
        exposures: u32,
        credits: u32,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().await;
        conn.execute(
            "UPDATE facts SET exposures = ?3, credits = ?4
             WHERE scope = ?1 AND key = ?2 AND state IN ('current', 'cold')",
            rusqlite::params![scope, key, exposures, credits],
        )
        .map_err(io_err)?;
        Ok(())
    }

    async fn forget_fact(&self, scope: &str, key: &str, at: Timestamp) -> Result<bool, StoreError> {
        let conn = self.conn.lock().await;
        let n = conn
            .execute(
                "UPDATE facts SET state = 'forgotten', valid_to = ?3
                 WHERE scope = ?1 AND key = ?2 AND state IN ('current', 'cold')",
                rusqlite::params![scope, key, at.0],
            )
            .map_err(io_err)?;
        Ok(n > 0)
    }

    async fn purge_facts(&self, scope: &str) -> Result<usize, StoreError> {
        let conn = self.conn.lock().await;
        conn.execute("DELETE FROM facts WHERE scope = ?1", [scope])
            .map_err(io_err)
    }

    async fn search_facts(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<Fact>, StoreError> {
        let current = self.facts(scope, "").await?;
        Ok(nscore::lexical_rank(
            &current,
            query,
            k,
            nscore::Activation {
                now: Timestamp(nscore::now_ms()),
                ..self.activation
            },
        ))
    }

    /// M11 T1.1, and `search_turns_hybrid`'s shape line for line: the lexical
    /// list is computed **first and kept**, and every path that is not a
    /// complete hybrid success returns it untouched — no encoder, no stored
    /// fact vectors, a service that will not answer, a dimension change, or a
    /// round trip past `[recall] rerank_budget_ms`. Same order, same count:
    /// the fallback is not a degraded hybrid, it is today's result.
    async fn search_facts_hybrid(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<Fact>, StoreError> {
        let lexical = self.search_facts(scope, query, k).await?;
        let Some(enc) = self.encoder.clone() else {
            return Ok(lexical);
        };
        if k == 0 {
            return Ok(lexical);
        }
        match self.hybrid_fact_hits(&enc, scope, query, k).await {
            Ok(Some(hits)) if !hits.is_empty() => Ok(hits),
            _ => Ok(lexical),
        }
    }

    async fn scopes(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare("SELECT DISTINCT scope FROM facts ORDER BY scope")
            .map_err(io_err)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(io_err)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(io_err)
    }

    async fn artifact(&self, id: &ArtifactId) -> Result<Vec<u8>, StoreError> {
        let conn = self.conn.lock().await;
        conn.query_row(
            "SELECT content FROM artifacts WHERE id = ?1",
            [hex(&id.0)],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .map_err(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => StoreError::NotFound,
            other => io_err(other),
        })
    }

    async fn put_artifact(&self, content: Vec<u8>) -> Result<ArtifactId, StoreError> {
        let id = ArtifactId::for_content(&content);
        let conn = self.conn.lock().await;
        conn.execute(
            "INSERT OR IGNORE INTO artifacts (id, content) VALUES (?1, ?2)",
            rusqlite::params![hex(&id.0), content],
        )
        .map_err(io_err)?;
        Ok(id)
    }

    async fn sessions(&self) -> Result<Vec<SessionId>, StoreError> {
        let conn = self.conn.lock().await;
        let mut stmt = conn
            .prepare(
                "SELECT session_id, MAX(at) AS last FROM events
                 GROUP BY session_id ORDER BY last DESC, session_id DESC",
            )
            .map_err(io_err)?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(io_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(SessionId(row.map_err(io_err)?));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::*;

    /// RQ-6(b): the store's fact search goes through `nscore::lexical_rank`, so a query
    /// typed without diacritics finds the fact stored with them, and the stored value is
    /// returned untouched.
    #[tokio::test]
    async fn search_facts_matches_across_diacritics() {
        let (_dir, store) = tmp_store();
        store
            .put_fact(Fact {
                key: "user.city".into(),
                value: serde_json::json!("Plzeň"),
                scope: "global".into(),
                ..Fact::default()
            })
            .await
            .unwrap();
        let hits = store
            .search_facts("global", "z Plzne ne, z Plzen", 5)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].value, serde_json::json!("Plzeň"));
    }

    fn tmp_store() -> (tempfile::TempDir, SqliteStore) {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).unwrap();
        (dir, store)
    }

    #[tokio::test]
    async fn append_load_round_trips_and_chain_verifies() {
        let (_d, store) = tmp_store();
        let sid = SessionId("s".into());
        let mut log = EventLog::new(sid.clone());
        log.append(1, Timestamp(1), EventKind::UserSaid { text: "hi".into() });
        log.append(
            1,
            Timestamp(2),
            EventKind::Replied {
                text: "hello".into(),
            },
        );
        store.append(&sid, log.events()).await.unwrap();

        let loaded = store.load(&sid).await.unwrap();
        assert_eq!(loaded, log.events().to_vec());
        assert!(EventLog::from_events(sid.clone(), loaded)
            .verify_chain()
            .is_ok());
        assert_eq!(
            store.load(&SessionId("other".into())).await.unwrap(),
            vec![]
        );
    }

    #[tokio::test]
    async fn append_is_idempotent_by_event_id() {
        let (_d, store) = tmp_store();
        let sid = SessionId("s".into());
        let mut log = EventLog::new(sid.clone());
        log.append(1, Timestamp(1), EventKind::UserSaid { text: "a".into() });
        store.append(&sid, log.events()).await.unwrap();
        log.append(1, Timestamp(2), EventKind::Replied { text: "b".into() });
        // re-append the WHOLE log: event 1 must be skipped, event 2 stored
        store.append(&sid, log.events()).await.unwrap();
        assert_eq!(store.load(&sid).await.unwrap().len(), 2);
    }

    /// WhatsApp plan D1: a guard, not a fix. Both pragmas already read back as wanted before D1
    /// (bundled SQLite's default `synchronous` is `FULL`); this keeps a later change from
    /// lowering either without a failing test.
    #[tokio::test]
    async fn a_store_opens_with_full_synchronous_writes() {
        let (_d, store) = tmp_store();
        let conn = store.conn.lock().await;
        let journal: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        let synchronous: i64 = conn
            .query_row("PRAGMA synchronous", [], |r| r.get(0))
            .unwrap();
        assert_eq!(journal.to_lowercase(), "wal");
        assert_eq!(synchronous, 2, "2 is FULL");
    }

    /// WhatsApp plan D1: a batch whose third event repeats an id fails, and none of it is stored.
    #[tokio::test]
    async fn a_turn_s_events_are_saved_together_or_not_at_all() {
        let (_d, store) = tmp_store();
        let sid = SessionId("s".into());
        let mut log = EventLog::new(sid.clone());
        log.append(1, Timestamp(1), EventKind::UserSaid { text: "a".into() });
        log.append(1, Timestamp(2), EventKind::Replied { text: "b".into() });
        let mut batch = log.events().to_vec();
        batch.push(batch[1].clone());
        assert!(store.append(&sid, &batch).await.is_err());
        assert_eq!(store.load(&sid).await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.sqlite");
        let sid = SessionId("s".into());
        {
            let store = SqliteStore::open(&path).unwrap();
            let mut log = EventLog::new(sid.clone());
            log.append(
                1,
                Timestamp(1),
                EventKind::UserSaid {
                    text: "persist me".into(),
                },
            );
            store.append(&sid, log.events()).await.unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let loaded = store.load(&sid).await.unwrap();
        assert_eq!(loaded.len(), 1);
        assert!(matches!(&loaded[0].kind, EventKind::UserSaid { text } if text == "persist me"));
    }

    #[tokio::test]
    async fn facts_upsert_and_prefix_query() {
        let (_d, store) = tmp_store();
        let mut f = Fact {
            key: "user.prefs.lang".into(),
            value: serde_json::json!("cs"),
            confidence: 1.0,
            uses: 0,
            last_validated: Timestamp(1),
            prov: Provenance::Constant,
            valid_from: Timestamp(1),
            ..Default::default()
        };
        store.put_fact(f.clone()).await.unwrap();
        f.value = serde_json::json!("en");
        store.put_fact(f.clone()).await.unwrap(); // same valid_from: in place
        assert_eq!(store.facts("global", "user.prefs").await.unwrap(), vec![f]);
        assert_eq!(store.facts("global", "orders").await.unwrap(), vec![]);
    }

    #[tokio::test]
    async fn fact_versions_scopes_search_forget_and_purge() {
        let (_d, store) = tmp_store();
        nsengine_conformance(&store).await;
    }

    /// M9 T4.1/T4.3, the second half of the shared conformance suite (it
    /// lives in ns-engine's `fitness_conformance`; this crate cannot depend
    /// on ns-engine, so the same assertions are inlined).
    #[tokio::test]
    async fn setting_fitness_updates_the_current_version_in_place_without_superseding() {
        let (_d, store) = tmp_store();
        let f = |key: &str, value: &str, at: u64| Fact {
            key: key.into(),
            value: serde_json::json!(value),
            last_validated: Timestamp(at),
            valid_from: Timestamp(at),
            prov: Provenance::Constant,
            ..Default::default()
        };
        let mut born = f("user.name", "Martin", 10);
        born.exposures = 4;
        born.credits = 1;
        store.put_fact(born).await.unwrap();
        let cur = store.facts("global", "user.name").await.unwrap();
        assert_eq!((cur[0].exposures, cur[0].credits), (4, 1));
        store.put_fact(f("user.name", "Peter", 20)).await.unwrap();
        let before = store.fact_history("global", "user.name").await.unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!((before[0].exposures, before[0].credits), (0, 0));

        store
            .set_fact_fitness("global", "user.name", 9, 3)
            .await
            .unwrap();
        let after = store.fact_history("global", "user.name").await.unwrap();
        assert_eq!(after.len(), 2, "no version was added");
        assert_eq!(
            after.iter().map(|f| f.value.clone()).collect::<Vec<_>>(),
            before.iter().map(|f| f.value.clone()).collect::<Vec<_>>()
        );
        assert_eq!(
            after.iter().map(|f| f.state).collect::<Vec<_>>(),
            before.iter().map(|f| f.state).collect::<Vec<_>>()
        );
        assert_eq!(
            after.iter().map(|f| f.valid_from).collect::<Vec<_>>(),
            before.iter().map(|f| f.valid_from).collect::<Vec<_>>()
        );
        assert_eq!((after[0].exposures, after[0].credits), (9, 3));
        assert_eq!((after[1].exposures, after[1].credits), (4, 1));
        store
            .set_fact_fitness("global", "user.name", 2, 0)
            .await
            .unwrap();
        let cur = store.facts("global", "user.name").await.unwrap();
        assert_eq!((cur[0].exposures, cur[0].credits), (2, 0));
        store
            .set_fact_fitness("global", "user.nothing", 5, 5)
            .await
            .unwrap();
    }

    /// A database written before the fitness columns existed opens, and every
    /// row in it reports 0/0 — the migration test that matters (M9 T4.1).
    #[tokio::test]
    async fn a_pre_m9_database_opens_and_reports_zero_exposures_and_credits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pre-m9.sqlite");
        {
            // The M6 versioned table, exactly as it was before M9 — scope is
            // present, so the v1 migration leaves it alone.
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE facts (
                     scope TEXT NOT NULL DEFAULT 'global',
                     key TEXT NOT NULL,
                     valid_from INTEGER NOT NULL,
                     valid_to INTEGER,
                     state TEXT NOT NULL DEFAULT 'current',
                     value_json TEXT NOT NULL,
                     confidence REAL NOT NULL,
                     uses INTEGER NOT NULL,
                     last_validated INTEGER NOT NULL,
                     prov_json TEXT NOT NULL,
                     trust TEXT NOT NULL DEFAULT 'System',
                     last_used INTEGER NOT NULL DEFAULT 0,
                     PRIMARY KEY (scope, key, valid_from)
                 );
                 INSERT INTO facts (scope, key, valid_from, state, value_json, confidence, uses,
                                    last_validated, prov_json, trust, last_used)
                 VALUES ('global', 'user.name', 10, 'current', '\"Martin\"', 1.0, 3, 10,
                         '{\"type\":\"Residual\"}', 'System', 10);",
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let cur = store.facts("global", "user").await.unwrap();
        assert_eq!(cur.len(), 1);
        assert_eq!(cur[0].uses, 3, "the pre-M9 columns are untouched");
        assert_eq!((cur[0].exposures, cur[0].credits), (0, 0));
        // And the new columns are writable on the migrated table.
        store
            .set_fact_fitness("global", "user.name", 6, 2)
            .await
            .unwrap();
        let cur = store.facts("global", "user").await.unwrap();
        assert_eq!((cur[0].exposures, cur[0].credits), (6, 2));
    }

    /// The shared conformance suite lives in ns-engine's store module; this
    /// crate cannot depend on ns-engine, so the same assertions are inlined.
    async fn nsengine_conformance(store: &dyn MemoryStore) {
        let f = |key: &str, value: &str, at: u64| Fact {
            key: key.into(),
            value: serde_json::json!(value),
            last_validated: Timestamp(at),
            valid_from: Timestamp(at),
            prov: Provenance::Constant,
            ..Default::default()
        };
        store.put_fact(f("user.name", "Martin", 10)).await.unwrap();
        let mut bumped = f("user.name", "Martin", 10);
        bumped.uses = 3;
        store.put_fact(bumped).await.unwrap();
        let cur = store.facts("global", "user").await.unwrap();
        assert_eq!((cur.len(), cur[0].uses), (1, 3));
        store.put_fact(f("user.name", "Peter", 20)).await.unwrap();
        let cur = store.facts("global", "user.name").await.unwrap();
        assert_eq!(cur.len(), 1);
        assert_eq!(cur[0].value, serde_json::json!("Peter"));
        let hist = store.fact_history("global", "user.name").await.unwrap();
        assert_eq!(hist.len(), 2);
        assert_eq!(hist[1].state, FactState::Superseded);
        assert_eq!(hist[1].valid_to, Some(Timestamp(20)));
        let mut other = f("user.name", "Jana", 30);
        other.scope = "chat42".into();
        store.put_fact(other).await.unwrap();
        assert_eq!(store.facts("global", "").await.unwrap().len(), 1);
        assert_eq!(
            store.scopes().await.unwrap(),
            vec!["chat42".to_string(), "global".to_string()]
        );
        store.put_fact(f("user.city", "Brno", 40)).await.unwrap();
        let hits = store.search_facts("global", "which city", 5).await.unwrap();
        assert_eq!(hits[0].key, "user.city");
        assert!(store
            .forget_fact("global", "user.name", Timestamp(50))
            .await
            .unwrap());
        assert!(store.facts("global", "user.name").await.unwrap().is_empty());
        assert_eq!(
            store.fact_history("global", "user.name").await.unwrap()[0].state,
            FactState::Forgotten
        );
        assert!(!store
            .forget_fact("global", "user.name", Timestamp(51))
            .await
            .unwrap());
        store.put_fact(f("user.name", "Martin", 60)).await.unwrap();
        assert_eq!(
            store
                .fact_history("global", "user.name")
                .await
                .unwrap()
                .len(),
            3
        );
        assert_eq!(store.purge_facts("global").await.unwrap(), 4);
        assert!(store.facts("global", "").await.unwrap().is_empty());
        assert_eq!(store.facts("chat42", "").await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn search_turns_uses_fts5_and_indexes_a_pre_existing_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fts.sqlite");
        let sid = SessionId("cli".into());
        {
            let store = SqliteStore::open(&path).unwrap();
            let mut log = EventLog::new(sid.clone());
            for (turn, user, bot) in [
                (1, "what time is it", "It is noon."),
                (2, "remember my name is Martin", "Got it."),
                (3, "and the time again, please?", "Still noon."),
            ] {
                log.append(
                    turn,
                    Timestamp(turn as u64),
                    EventKind::UserSaid { text: user.into() },
                );
                log.append(
                    turn,
                    Timestamp(turn as u64),
                    EventKind::Replied { text: bot.into() },
                );
            }
            store.append(&sid, log.events()).await.unwrap();
            let hits = store.search_turns(&sid, "what time?", 5).await.unwrap();
            assert_eq!(hits[0].turn, 1, "{hits:?}");
            assert_eq!(hits[0].speaker, "user");
            assert!(hits.iter().all(|h| h.text.contains("time")));
            assert!(store.search_turns(&sid, "hi", 5).await.unwrap().is_empty());
            assert!(store
                .search_turns(&SessionId("other".into()), "time", 5)
                .await
                .unwrap()
                .is_empty());
            // proposals / tool outputs are not returned as turns
            assert!(store
                .search_turns(&sid, "martin", 5)
                .await
                .unwrap()
                .iter()
                .all(|h| h.speaker == "user"));
        }
        // A log written before the index existed is indexed on open.
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("DROP TRIGGER events_fts_ai; DROP TABLE events_fts;")
                .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let hits = store.search_turns(&sid, "noon", 5).await.unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|h| h.speaker == "bot"));
    }

    /// The corpus of [`search_turns_uses_fts5_and_indexes_a_pre_existing_log`],
    /// written into a fresh store built however `build` says.
    async fn fts_corpus(
        path: &std::path::Path,
        build: impl Fn(SqliteStore) -> SqliteStore,
    ) -> (SqliteStore, SessionId) {
        let store = build(SqliteStore::open(path).unwrap());
        let sid = SessionId("cli".into());
        let mut log = EventLog::new(sid.clone());
        for (turn, user, bot) in [
            (1u32, "what time is it", "It is noon."),
            (2, "remember my name is Martin", "Got it."),
            (3, "and the time again, please?", "Still noon."),
        ] {
            log.append(
                turn,
                Timestamp(turn as u64),
                EventKind::UserSaid { text: user.into() },
            );
            log.append(
                turn,
                Timestamp(turn as u64),
                EventKind::Replied { text: bot.into() },
            );
        }
        store.append(&sid, log.events()).await.unwrap();
        (store, sid)
    }

    /// M9 T3.2: the rescoring pass is wired in unconditionally, so the test
    /// that matters is that at weight 0 it is not a pass at all — same hits,
    /// same order, same scores as a store that never heard of it.
    #[tokio::test]
    async fn search_turns_order_is_unchanged_at_weight_zero() {
        let dir = tempfile::tempdir().unwrap();
        let (plain, sid) = fts_corpus(&dir.path().join("plain.sqlite"), |s| s).await;
        let (zero, _) = fts_corpus(&dir.path().join("zero.sqlite"), |s| {
            s.with_activation(0.0, 7.0)
        })
        .await;
        for q in ["noon", "time", "what time?", "martin"] {
            for k in [1usize, 5] {
                let a = plain.search_turns(&sid, q, k).await.unwrap();
                let b = zero.search_turns(&sid, q, k).await.unwrap();
                assert_eq!(a.len(), b.len(), "{q:?} k={k}");
                assert_eq!(
                    a.iter().map(|h| (h.turn, h.speaker)).collect::<Vec<_>>(),
                    b.iter().map(|h| (h.turn, h.speaker)).collect::<Vec<_>>(),
                    "{q:?} k={k}"
                );
                for (x, y) in a.iter().zip(b.iter()) {
                    assert_eq!(x.score, y.score, "{q:?} k={k}: the score moved too");
                }
            }
        }
    }

    /// "time" is said once in turn 1 and once in turn 3. bm25 puts the
    /// shorter line first by 0.033; two turns of decay at weight 1 is worth
    /// 0.095, so the newer line wins — which is the whole claim.
    #[tokio::test]
    async fn a_recent_turn_outranks_an_older_equal_match_at_weight_one() {
        let dir = tempfile::tempdir().unwrap();
        let (off, sid) = fts_corpus(&dir.path().join("off.sqlite"), |s| s).await;
        let (on, _) = fts_corpus(&dir.path().join("on.sqlite"), |s| {
            s.with_activation(1.0, 7.0)
        })
        .await;
        let turns = |hits: &[nscore::TurnHit]| hits.iter().map(|h| h.turn).collect::<Vec<_>>();
        assert_eq!(
            turns(&off.search_turns(&sid, "time", 5).await.unwrap()),
            vec![1, 3],
            "bm25 alone prefers the older, shorter line"
        );
        assert_eq!(
            turns(&on.search_turns(&sid, "time", 5).await.unwrap()),
            vec![3, 1],
            "the recency term reverses it"
        );
        // And it reorders rather than admitting: a query nothing matches
        // still returns nothing, however recent the session is.
        assert!(on
            .search_turns(&sid, "invoice", 5)
            .await
            .unwrap()
            .is_empty());
    }

    fn digest(session: &str, scope: &str, topic: &str, at: u64) -> SessionDigest {
        SessionDigest {
            session: SessionId(session.into()),
            scope: scope.into(),
            summary: SessionSummary {
                through_turn: 9,
                topic: topic.into(),
                established: vec!["the invoice was sent".into()],
                open: vec!["waiting on the reply".into()],
                trust: Trust::External,
                rebuilt_from: 1,
            },
            last_turn: 11,
            at: Timestamp(at),
        }
    }

    /// Pins the digest round trip, including the two things the columns
    /// exist for: `trust` survives the write (M6 §5.1 — an External digest
    /// must not launder into a System one), and the digest is still there
    /// after a reopen.
    #[tokio::test]
    async fn session_digest_round_trips_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("d.sqlite");
        let d = digest("s1", "global", "renewing the domain", 100);
        {
            let store = SqliteStore::open(&path).unwrap();
            store.put_session_digest(&d).await.unwrap();
            assert_eq!(
                store.session_digests("global", 5).await.unwrap(),
                vec![d.clone()]
            );
        }
        let store = SqliteStore::open(&path).unwrap();
        let back = store.session_digests("global", 5).await.unwrap();
        assert_eq!(back, vec![d]);
        assert_eq!(back[0].summary.trust, Trust::External);
    }

    /// The FTS index is external-content over a table that is *rewritten*:
    /// without the update trigger's `('delete', …)` half the old topic stays
    /// indexed and `search_digests` keeps returning the digest by a word it
    /// no longer contains.
    #[tokio::test]
    async fn rewriting_a_digest_replaces_the_row_and_its_fts_entry() {
        let (_d, store) = tmp_store();
        store
            .put_session_digest(&digest("s1", "global", "renewing the domain", 100))
            .await
            .unwrap();
        assert_eq!(
            store
                .search_digests("global", "domain", 5)
                .await
                .unwrap()
                .len(),
            1
        );

        store
            .put_session_digest(&digest("s1", "global", "booking the flight", 200))
            .await
            .unwrap();
        let all = store.session_digests("global", 5).await.unwrap();
        assert_eq!(all.len(), 1, "one digest per session, not two");
        assert_eq!(all[0].summary.topic, "booking the flight");
        assert!(
            store
                .search_digests("global", "domain", 5)
                .await
                .unwrap()
                .is_empty(),
            "the replaced topic must leave the index with the row"
        );
        assert_eq!(
            store.search_digests("global", "flight", 5).await.unwrap()[0].session,
            SessionId("s1".into())
        );
    }

    /// A digest is searchable by a word of its topic, and scope is a wall:
    /// digests of one scope are never an answer for another (M6 §6.6).
    #[tokio::test]
    async fn search_digests_matches_topic_text_and_never_crosses_scope() {
        let (_d, store) = tmp_store();
        store
            .put_session_digest(&digest("s1", "global", "renewing the domain", 100))
            .await
            .unwrap();
        store
            .put_session_digest(&digest("s2", "chat42", "renewing the domain", 200))
            .await
            .unwrap();
        let hits = store.search_digests("global", "domain", 5).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session, SessionId("s1".into()));
        assert!(store
            .search_digests("global", "unrelated", 5)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(store.session_digests("chat42", 5).await.unwrap().len(), 1);
        // `established` and `open` are indexed too, not just the topic.
        assert_eq!(
            store
                .search_digests("chat42", "invoice", 5)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    /// A database written before the digest index existed is indexed on
    /// open, the way `events_fts` is — otherwise the first upgrade silently
    /// loses every digest already written.
    #[tokio::test]
    async fn session_digests_fts_is_rebuilt_for_a_pre_existing_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sqlite");
        {
            let store = SqliteStore::open(&path).unwrap();
            store
                .put_session_digest(&digest("s1", "global", "renewing the domain", 100))
                .await
                .unwrap();
        }
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "DROP TRIGGER session_digests_fts_ai;
                 DROP TRIGGER session_digests_fts_au;
                 DROP TRIGGER session_digests_fts_ad;
                 DROP TABLE session_digests_fts;",
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(
            store
                .search_digests("global", "domain", 5)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    /// Cross-session recall (M7 §8): one FTS query over both sessions, with
    /// the hits of each ranked against the other and tagged with the session
    /// they came from.
    #[tokio::test]
    async fn search_turns_in_ranks_two_sessions_together() {
        let (_d, store) = tmp_store();
        for (name, turn, user, bot) in [
            ("s1", 1u32, "where is the invoice folder", "On the desktop."),
            ("s2", 1, "print the invoice please", "Printed."),
            ("s3", 1, "the invoice is late", "Noted."),
        ] {
            let sid = SessionId(name.into());
            let mut log = EventLog::new(sid.clone());
            log.append(
                turn,
                Timestamp(1),
                EventKind::UserSaid { text: user.into() },
            );
            log.append(turn, Timestamp(2), EventKind::Replied { text: bot.into() });
            store.append(&sid, log.events()).await.unwrap();
        }
        let sessions = [SessionId("s1".into()), SessionId("s2".into())];
        let hits = store
            .search_turns_in(&sessions, "invoice", 10)
            .await
            .unwrap();
        let seen: std::collections::HashSet<&str> =
            hits.iter().map(|h| h.session.0.as_str()).collect();
        assert_eq!(seen, ["s1", "s2"].into_iter().collect());
        assert!(hits.iter().all(|h| h.text.contains("invoice")));
        assert!(
            hits.windows(2).all(|w| w[0].score >= w[1].score),
            "merged, best first: {hits:?}"
        );
        assert!(
            !hits.iter().any(|h| h.session.0 == "s3"),
            "a session not asked for is not searched"
        );
        // Single-session `search_turns` is the same query with one id.
        let one = store
            .search_turns(&SessionId("s1".into()), "invoice", 10)
            .await
            .unwrap();
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].session, SessionId("s1".into()));
    }

    #[tokio::test]
    async fn pre_m6_facts_table_is_migrated_to_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("old.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE facts (
                     key TEXT PRIMARY KEY, value_json TEXT NOT NULL, confidence REAL NOT NULL,
                     uses INTEGER NOT NULL, last_validated INTEGER NOT NULL, prov_json TEXT NOT NULL);
                 INSERT INTO facts VALUES ('user.name', '\"Peter\"', 1.0, 14, 1788370524628, '{\"type\":\"Residual\"}');
                 INSERT INTO facts VALUES ('user.age', '\"17\"', 1.0, 14, 1788370533598, '{\"type\":\"Residual\"}');",
            )
            .unwrap();
        }
        let store = SqliteStore::open(&path).unwrap();
        let facts = store.facts("global", "").await.unwrap();
        assert_eq!(facts.len(), 2);
        let name = facts.iter().find(|f| f.key == "user.name").unwrap();
        assert_eq!(name.value, serde_json::json!("Peter"));
        assert_eq!(name.uses, 14);
        assert_eq!(name.valid_from, Timestamp(1788370524628));
        assert_eq!(name.state, FactState::Current);
        assert_eq!(name.trust, Trust::System);
        assert_eq!(
            name.last_used,
            Timestamp(1788370524628),
            "migrated rows count as just used"
        );
        // reopening is a no-op
        drop(store);
        let store = SqliteStore::open(&path).unwrap();
        assert_eq!(store.facts("global", "").await.unwrap().len(), 2);
        // and the new schema takes versions
        store
            .put_fact(Fact {
                key: "user.name".into(),
                value: serde_json::json!("Martin"),
                valid_from: Timestamp(1788370524629),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(
            store
                .fact_history("global", "user.name")
                .await
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn artifacts_are_content_addressed() {
        let (_d, store) = tmp_store();
        let id = store.put_artifact(b"payload".to_vec()).await.unwrap();
        assert_eq!(id, ArtifactId::for_content(b"payload"));
        assert_eq!(store.artifact(&id).await.unwrap(), b"payload".to_vec());
        assert!(matches!(
            store.artifact(&ArtifactId([9u8; 32])).await,
            Err(StoreError::NotFound)
        ));
    }

    #[tokio::test]
    async fn sessions_lists_newest_first() {
        let dir = tempfile::tempdir().unwrap();
        let store = SqliteStore::open(&dir.path().join("s.sqlite")).unwrap();
        for (name, at) in [("old", 1u64), ("new", 9), ("mid", 5)] {
            let sid = SessionId(name.into());
            let mut log = EventLog::new(sid.clone());
            log.append(1, Timestamp(at), EventKind::UserSaid { text: "x".into() });
            store.append(&sid, log.events()).await.unwrap();
        }
        let names: Vec<String> = store
            .sessions()
            .await
            .unwrap()
            .into_iter()
            .map(|s| s.0)
            .collect();
        assert_eq!(names, vec!["new", "mid", "old"]);
    }

    // ----- M8 Phase 3: the hybrid arm -------------------------------------

    /// A scripted stand-in for bge-m3 over loopback.
    ///
    /// Not a mock of HTTP — the transport is `nsevolution::LocalEvaluator`'s
    /// and is tested there. What this has to reproduce is the only property
    /// the store depends on: two texts that mean the same thing are close
    /// even when they share no token. Each concept is a synonym set, the
    /// vector is the L2-normalised count over the sets, and the "reranker" is
    /// the same cosine — which is exactly the bi-encoder/cross-encoder
    /// relationship in miniature and keeps the test honest about ordering
    /// rather than about a model.
    struct ScriptedEncoder {
        model: String,
        embeds: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        delay_ms: u64,
        /// When set, every call fails the way an unreachable service does.
        down: bool,
        /// Reranks answered, as `embeds` counts embeddings.
        reranks: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        /// This many calls fail before any succeeds.
        failures: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        /// Added to `delay_ms` for an embedding only, or a rerank only.
        embed_delay_ms: u64,
        rerank_delay_ms: u64,
    }

    const CONCEPTS: &[&[&str]] = &[
        &["budget", "money", "spend", "crowns", "cost"],
        &["name", "who", "martin", "called"],
        &["deadline", "friday", "due", "when"],
    ];

    impl ScriptedEncoder {
        fn new(model: &str) -> Self {
            Self {
                model: model.into(),
                embeds: Default::default(),
                delay_ms: 0,
                down: false,
                reranks: Default::default(),
                failures: Default::default(),
                embed_delay_ms: 0,
                rerank_delay_ms: 0,
            }
        }
        /// One failure off `failures`, if any are left.
        fn fails_now(&self) -> bool {
            self.failures
                .fetch_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |n| n.checked_sub(1),
                )
                .is_ok()
        }
        fn vector(text: &str) -> Vec<f32> {
            let tokens = nscore::query_tokens(text);
            let mut v: Vec<f32> = CONCEPTS
                .iter()
                .map(|set| {
                    tokens
                        .iter()
                        .filter(|t| set.iter().any(|w| t.starts_with(w)))
                        .count() as f32
                })
                .collect();
            let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            if norm > 0.0 {
                for x in v.iter_mut() {
                    *x /= norm;
                }
            }
            v
        }
    }

    #[async_trait]
    impl nscore::TextEncoder for ScriptedEncoder {
        fn model(&self) -> &str {
            &self.model
        }
        async fn embed(&self, texts: &[String], _kind: &str) -> Result<Vec<Vec<f32>>, StoreError> {
            if self.down || self.fails_now() {
                return Err(StoreError::Io("connection refused".into()));
            }
            let delay = self.delay_ms + self.embed_delay_ms;
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            self.embeds
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            Ok(texts.iter().map(|t| Self::vector(t)).collect())
        }
        async fn rerank(
            &self,
            query: &str,
            docs: &[String],
            k: usize,
        ) -> Result<Vec<(usize, f32)>, StoreError> {
            if self.down || self.fails_now() {
                return Err(StoreError::Io("connection refused".into()));
            }
            let delay = self.delay_ms + self.rerank_delay_ms;
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
            }
            self.reranks
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let q = Self::vector(query);
            let mut scored: Vec<(usize, f32)> = docs
                .iter()
                .enumerate()
                .map(|(i, d)| (i, nscore::cosine(&q, &Self::vector(d)).unwrap_or(0.0)))
                .collect();
            scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(k);
            Ok(scored)
        }
    }

    fn corpus_store(
        enc: Option<std::sync::Arc<dyn nscore::TextEncoder>>,
    ) -> (tempfile::TempDir, SqliteStore, SessionId) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SqliteStore::open(&dir.path().join("t.sqlite")).unwrap();
        if let Some(e) = enc {
            store = store.with_encoder(e);
        }
        (dir, store, SessionId("s".into()))
    }

    async fn fill(store: &SqliteStore, sid: &SessionId) {
        let mut log = EventLog::new(sid.clone());
        for (i, text) in [
            "our budget for the whole campaign is 2000 crowns",
            "can you open the browser",
            "the printer is out of paper",
            "my name is Martin and I work at a print shop",
        ]
        .iter()
        .enumerate()
        {
            log.append(
                i as u32 + 1,
                Timestamp(i as u64 + 1),
                EventKind::UserSaid {
                    text: (*text).into(),
                },
            );
        }
        store.append(sid, log.events()).await.unwrap();
    }

    /// T3.1's exit criterion: the backfill is resumable, so a second run
    /// over the same log embeds nothing and dials nothing.
    #[tokio::test]
    async fn backfilling_twice_embeds_nothing_the_second_time() {
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let calls = enc.embeds.clone();
        let (_d, store, sid) = corpus_store(Some(enc));
        fill(&store, &sid).await;

        assert_eq!(store.backfill_embeddings(100).await.unwrap(), 4);
        let after_first = calls.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(store.backfill_embeddings(100).await.unwrap(), 0);
        assert_eq!(
            calls.load(std::sync::atomic::Ordering::Relaxed),
            after_first,
            "a resumed backfill with nothing to do must not call /embed at all"
        );
    }

    /// The backfill is bounded, and a bound that is not respected is a turn's
    /// worth of latency in an idle pass.
    #[tokio::test]
    async fn the_backfill_runs_in_bounded_batches() {
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let (_d, store, sid) = corpus_store(Some(enc));
        fill(&store, &sid).await;
        assert_eq!(store.backfill_embeddings(2).await.unwrap(), 2);
        assert_eq!(store.backfill_embeddings(2).await.unwrap(), 2);
        assert_eq!(store.backfill_embeddings(2).await.unwrap(), 0);
    }

    /// T3.1: a stored vector records its model, so a model change
    /// invalidates rather than mixes two geometries in one index.
    #[tokio::test]
    async fn a_model_change_invalidates_rather_than_mixing() {
        let (dir, store, sid) =
            corpus_store(Some(std::sync::Arc::new(ScriptedEncoder::new("bge-m3"))));
        fill(&store, &sid).await;
        assert_eq!(store.backfill_embeddings(100).await.unwrap(), 4);
        drop(store);

        let store = SqliteStore::open(&dir.path().join("t.sqlite"))
            .unwrap()
            .with_encoder(std::sync::Arc::new(ScriptedEncoder::new("e5-small")));
        // Every row is unembedded *for the new model*: nothing is reused and
        // nothing is compared across the two.
        assert_eq!(store.backfill_embeddings(100).await.unwrap(), 4);
        assert_eq!(store.backfill_embeddings(100).await.unwrap(), 0);
    }

    /// T3.2's exit criterion, stated the way the plan states it: with no
    /// vectors and no encoder the hybrid result is *exactly* today's bm25
    /// list — same order, same count — not a degraded hybrid.
    #[tokio::test]
    async fn without_an_encoder_the_hybrid_search_is_exactly_the_bm25_list() {
        let (_d, store, sid) = corpus_store(None);
        fill(&store, &sid).await;
        let q = "what is our budget for the campaign";
        let lexical = store.search_turns(&sid, q, 5).await.unwrap();
        let hybrid = store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        assert_eq!(hybrid, lexical);
    }

    /// The same criterion with the service *down* rather than absent, and
    /// with vectors already stored: the failure must not cost a line.
    #[tokio::test]
    async fn with_the_service_down_the_hybrid_search_is_exactly_the_bm25_list() {
        let (dir, store, sid) =
            corpus_store(Some(std::sync::Arc::new(ScriptedEncoder::new("bge-m3"))));
        fill(&store, &sid).await;
        store.backfill_embeddings(100).await.unwrap();
        let q = "what is our budget for the campaign";
        let lexical = store.search_turns(&sid, q, 5).await.unwrap();
        drop(store);

        let mut down = ScriptedEncoder::new("bge-m3");
        down.down = true;
        let store = SqliteStore::open(&dir.path().join("t.sqlite"))
            .unwrap()
            .with_encoder(std::sync::Arc::new(down));
        let hybrid = store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        assert_eq!(hybrid, lexical);
    }

    /// What the phase is for: a question with no token in common with the
    /// line it is asking about. bm25 cannot return it; the fused arm does.
    #[tokio::test]
    async fn the_vector_arm_finds_a_paraphrase_bm25_cannot() {
        let (_d, store, sid) =
            corpus_store(Some(std::sync::Arc::new(ScriptedEncoder::new("bge-m3"))));
        fill(&store, &sid).await;
        store.backfill_embeddings(100).await.unwrap();
        let q = "how much money are we allowed to spend";
        let target = "our budget for the whole campaign is 2000 crowns";

        let lexical = store.search_turns(&sid, q, 5).await.unwrap();
        assert!(
            !lexical.iter().any(|h| h.text == target),
            "bm25 was expected to miss this, and the arm is pointless if it does not: {lexical:?}"
        );
        let hybrid = store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        assert_eq!(hybrid.first().map(|h| h.text.as_str()), Some(target));
    }

    /// T3.5: a recall that would exceed `rerank_budget_ms` falls back to
    /// lexical rather than holding the turn.
    #[tokio::test]
    async fn a_recall_over_the_rerank_budget_falls_back_to_lexical() {
        let (dir, store, sid) =
            corpus_store(Some(std::sync::Arc::new(ScriptedEncoder::new("bge-m3"))));
        fill(&store, &sid).await;
        store.backfill_embeddings(100).await.unwrap();
        let q = "what is our budget for the campaign";
        let lexical = store.search_turns(&sid, q, 5).await.unwrap();
        drop(store);

        let mut slow = ScriptedEncoder::new("bge-m3");
        slow.delay_ms = 60;
        let store = SqliteStore::open(&dir.path().join("t.sqlite"))
            .unwrap()
            .with_encoder(std::sync::Arc::new(slow))
            .with_recall(Recall {
                coarse_k: 10,
                rerank_budget_ms: 1,
            });
        let started = std::time::Instant::now();
        let hybrid = store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        assert_eq!(hybrid, lexical, "over budget must return today's list");
        // The budget bounds the wait too: one slow round trip, not two.
        assert!(
            started.elapsed().as_millis() < 200,
            "{:?}",
            started.elapsed()
        );
    }

    /// T3.6's substrate: digests are embedded by the same backfill and read
    /// back by cosine, and without vectors the step simply does not happen.
    #[tokio::test]
    async fn nearest_digests_ranks_by_cosine_and_is_empty_without_vectors() {
        let digest = |sid: &str, topic: &str| nscore::SessionDigest {
            session: SessionId(sid.into()),
            scope: "global".into(),
            summary: nscore::SessionSummary {
                topic: topic.into(),
                established: vec![],
                open: vec![],
                trust: Trust::User,
                through_turn: 2,
                rebuilt_from: 1,
            },
            last_turn: 2,
            at: Timestamp(1),
        };
        let (_d, store, _sid) =
            corpus_store(Some(std::sync::Arc::new(ScriptedEncoder::new("bge-m3"))));
        store
            .put_session_digest(&digest("a", "what the campaign budget is"))
            .await
            .unwrap();
        store
            .put_session_digest(&digest("b", "the deadline on friday"))
            .await
            .unwrap();

        assert!(
            store
                .nearest_digests("global", "how much can we spend", 2)
                .await
                .unwrap()
                .is_empty(),
            "no vectors stored yet: the exemplars step did not happen"
        );
        store.backfill_embeddings(100).await.unwrap();
        let near = store
            .nearest_digests("global", "how much can we spend", 1)
            .await
            .unwrap();
        assert_eq!(near.len(), 1);
        assert_eq!(near[0].session, SessionId("a".into()));
    }

    // ----- M11 T1.1: the hybrid facts arm ---------------------------------

    fn a_fact(key: &str, value: &str, at: u64) -> Fact {
        Fact {
            key: key.into(),
            value: serde_json::json!(value),
            confidence: 1.0,
            uses: 0,
            last_validated: Timestamp(at),
            prov: nscore::Provenance::Constant,
            valid_from: Timestamp(at),
            ..Default::default()
        }
    }

    /// The facts the two arms are measured over: one the paraphrase is aimed
    /// at, and two that share the concept space so a hit means the retriever
    /// chose rather than returned.
    async fn seed_facts(store: &SqliteStore) {
        for (i, (key, value)) in [
            ("campaign.budget", "2000 crowns for the whole campaign"),
            ("user.name", "Martin, works at a print shop"),
            ("fair.deadline", "everything finished before friday"),
        ]
        .iter()
        .enumerate()
        {
            store
                .put_fact(a_fact(key, value, i as u64 + 1))
                .await
                .unwrap();
        }
    }

    /// M11 T1.1's safety line, in its strongest form: vectors *are* in the
    /// table, and the service is the thing that is gone. The hybrid list has
    /// to be the lexical list — same order, same count — not a ranking over
    /// whatever half of the path completed.
    #[tokio::test]
    async fn hybrid_search_facts_equals_lexical_with_the_service_down() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("facts.sqlite");

        // With no encoder at all, first: the four implementors' case.
        {
            let store = SqliteStore::open(&path).unwrap();
            seed_facts(&store).await;
            for q in ["campaign budget", "martin", "deadline friday", "nothing"] {
                assert_eq!(
                    store.search_facts_hybrid("global", q, 5).await.unwrap(),
                    store.search_facts("global", q, 5).await.unwrap(),
                    "no encoder must be today's list for {q:?}"
                );
            }
        }
        // Then with the vectors written and the service refusing: the same
        // store file, a second encoder that is down.
        {
            let up = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
            let store = SqliteStore::open(&path).unwrap().with_encoder(up);
            assert!(
                store.backfill_embeddings(100).await.unwrap() >= 3,
                "the three facts have to be embedded for this to test anything"
            );
        }
        let down = std::sync::Arc::new(ScriptedEncoder {
            down: true,
            ..ScriptedEncoder::new("bge-m3")
        });
        let store = SqliteStore::open(&path).unwrap().with_encoder(down);
        for q in ["campaign budget", "martin", "deadline friday", "nothing"] {
            let lexical = store.search_facts("global", q, 5).await.unwrap();
            let hybrid = store.search_facts_hybrid("global", q, 5).await.unwrap();
            assert_eq!(
                hybrid, lexical,
                "service down must be today's list for {q:?}"
            );
        }
    }

    /// The reason the arm exists: a question asked in words the fact does not
    /// contain. `lexical_rank` drops it — no token in common is no candidate
    /// at all — and the cosine arm puts it back.
    #[tokio::test]
    async fn a_paraphrased_fact_query_hits_under_hybrid_and_misses_lexically() {
        let dir = tempfile::tempdir().unwrap();
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let store = SqliteStore::open(&dir.path().join("f.sqlite"))
            .unwrap()
            .with_encoder(enc);
        seed_facts(&store).await;

        let q = "how much money";
        let lexical = store.search_facts("global", q, 5).await.unwrap();
        assert!(
            !lexical.iter().any(|f| f.key == "campaign.budget"),
            "the corpus is wrong if lexical already finds it: {lexical:?}"
        );
        let hybrid = store.search_facts_hybrid("global", q, 5).await.unwrap();
        assert_eq!(
            hybrid.first().map(|f| f.key.as_str()),
            Some("campaign.budget"),
            "the paraphrase has to land on the fact it is about: {hybrid:?}"
        );

        // And the verbatim query is not regressed by the second arm.
        let verbatim = store
            .search_facts_hybrid("global", "campaign budget", 5)
            .await
            .unwrap();
        assert_eq!(
            verbatim.first().map(|f| f.key.as_str()),
            Some("campaign.budget")
        );
    }

    /// Write time, not only the pass: the vector is there before any backfill
    /// has run, and the backfill then has nothing left to do for it.
    #[tokio::test]
    async fn put_fact_writes_the_vector_and_the_backfill_is_idempotent_after_it() {
        let dir = tempfile::tempdir().unwrap();
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let store = SqliteStore::open(&dir.path().join("f.sqlite"))
            .unwrap()
            .with_encoder(enc);
        seed_facts(&store).await;
        assert_eq!(
            store.backfill_embeddings(100).await.unwrap(),
            0,
            "put_fact embedded them; the backfill must find nothing"
        );
        assert_eq!(
            store.fact_vectors("global", "bge-m3").await.unwrap().len(),
            3
        );

        // A superseded version stops being retrievable: the new row is a new
        // rowid, and the old one is filtered out by state.
        store
            .put_fact(a_fact("campaign.budget", "4000 crowns instead", 9))
            .await
            .unwrap();
        let live = store.fact_vectors("global", "bge-m3").await.unwrap();
        assert_eq!(
            live.len(),
            3,
            "one version per key stays reachable: {live:?}"
        );
        assert!(live
            .iter()
            .any(|(f, _)| f.key == "campaign.budget" && f.valid_from == Timestamp(9)));
    }

    // ----- RC-1: a write that keeps the text is not embedded again --------

    fn embeds(enc: &ScriptedEncoder) -> usize {
        enc.embeds.load(std::sync::atomic::Ordering::Relaxed)
    }

    async fn live_vector(store: &SqliteStore, model: &str, key: &str) -> Option<Vec<f32>> {
        store
            .fact_vectors("global", model)
            .await
            .unwrap()
            .into_iter()
            .find(|(f, _)| f.key == key)
            .map(|(_, v)| v)
    }

    /// What the reply does to every fact it showed: a use counted, nothing
    /// else. The text a vector is made from did not move, so no request.
    #[tokio::test]
    async fn a_write_that_only_counts_a_use_is_not_embedded_again() {
        let dir = tempfile::tempdir().unwrap();
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let store = SqliteStore::open(&dir.path().join("f.sqlite"))
            .unwrap()
            .with_encoder(enc.clone());
        seed_facts(&store).await;
        assert_eq!(embeds(&enc), 3);

        let mut f = store.facts("global", "campaign.budget").await.unwrap()[0].clone();
        f.uses += 1;
        f.last_used = Timestamp(99);
        f.confidence = 0.5;
        f.last_validated = Timestamp(99);
        f.exposures += 1;
        f.state = FactState::Cold;
        store.put_fact(f.clone()).await.unwrap();

        assert_eq!(embeds(&enc), 3, "a counter write sent a request");
        let stored = store.facts("global", "campaign.budget").await.unwrap();
        assert_eq!(stored[0].uses, 1, "the write itself still lands");
        assert_eq!(
            live_vector(&store, "bge-m3", "campaign.budget").await,
            Some(ScriptedEncoder::vector(&fact_text(&f.key, &f.value)))
        );
    }

    /// A new value is a new text, whether it is written in place or as a
    /// new version, and its vector replaces the old one.
    #[tokio::test]
    async fn a_changed_value_is_embedded_again() {
        let dir = tempfile::tempdir().unwrap();
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let store = SqliteStore::open(&dir.path().join("f.sqlite"))
            .unwrap()
            .with_encoder(enc.clone());
        seed_facts(&store).await;

        // In place: the same version, another value.
        let mut f = store.facts("global", "campaign.budget").await.unwrap()[0].clone();
        f.value = serde_json::json!("the money is due on friday");
        store.put_fact(f.clone()).await.unwrap();
        assert_eq!(embeds(&enc), 4);
        assert_eq!(
            live_vector(&store, "bge-m3", "campaign.budget").await,
            Some(ScriptedEncoder::vector(&fact_text(&f.key, &f.value))),
            "the vector is the new text's"
        );

        // As a new version.
        let g = a_fact("user.name", "who is called Jana", 9);
        store.put_fact(g.clone()).await.unwrap();
        assert_eq!(embeds(&enc), 5);
        assert_eq!(
            live_vector(&store, "bge-m3", "user.name").await,
            Some(ScriptedEncoder::vector(&fact_text(&g.key, &g.value)))
        );
    }

    /// The vector check is per model: a fact written while the service was
    /// down, or before a change of model, gets its vector on the next write
    /// even when that write leaves the text as it was.
    #[tokio::test]
    async fn a_fact_with_no_vector_for_this_model_gets_one_on_its_next_write() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f.sqlite");
        {
            let down = std::sync::Arc::new(ScriptedEncoder {
                down: true,
                ..ScriptedEncoder::new("bge-m3")
            });
            let store = SqliteStore::open(&path).unwrap().with_encoder(down);
            seed_facts(&store).await;
            assert!(store
                .fact_vectors("global", "bge-m3")
                .await
                .unwrap()
                .is_empty());
        }

        let count_a_use = |mut f: Fact| {
            f.uses += 1;
            f
        };

        let up = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let store = SqliteStore::open(&path).unwrap().with_encoder(up.clone());
        let f = store.facts("global", "campaign.budget").await.unwrap()[0].clone();
        store.put_fact(count_a_use(f)).await.unwrap();
        assert_eq!(
            embeds(&up),
            1,
            "written with the service down: embedded now"
        );
        assert!(live_vector(&store, "bge-m3", "campaign.budget")
            .await
            .is_some());
        drop(store);

        let other = std::sync::Arc::new(ScriptedEncoder::new("e5-small"));
        let store = SqliteStore::open(&path)
            .unwrap()
            .with_encoder(other.clone());
        let f = store.facts("global", "campaign.budget").await.unwrap()[0].clone();
        store.put_fact(count_a_use(f)).await.unwrap();
        assert_eq!(
            embeds(&other),
            1,
            "a vector for bge-m3 is not one for e5-small"
        );
        assert!(live_vector(&store, "e5-small", "campaign.budget")
            .await
            .is_some());
    }

    // ----- RC-2: one embedding and one rerank for one question ------------

    fn reranks(enc: &ScriptedEncoder) -> usize {
        enc.reranks.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A turn searches the same facts with the same question for every
    /// emitter call and for the reply: the question is embedded once.
    #[tokio::test]
    async fn the_same_question_is_embedded_once() {
        let dir = tempfile::tempdir().unwrap();
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let store = SqliteStore::open(&dir.path().join("f.sqlite"))
            .unwrap()
            .with_encoder(enc.clone());
        seed_facts(&store).await;
        let sid = SessionId("s".into());
        fill(&store, &sid).await;
        store.backfill_embeddings(100).await.unwrap();
        let before = embeds(&enc);

        let q = "how much money";
        let first = store.search_facts_hybrid("global", q, 5).await.unwrap();
        let second = store.search_facts_hybrid("global", q, 5).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(embeds(&enc), before + 1);
        // The turn search of a Deep turn asks the same question.
        store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        assert_eq!(
            embeds(&enc),
            before + 1,
            "the turn search embedded it again"
        );
        // Another question is another request.
        store
            .search_facts_hybrid("global", "deadline friday", 5)
            .await
            .unwrap();
        assert_eq!(embeds(&enc), before + 2);
    }

    /// The same documents in the same order are reranked once; a fact
    /// written between two searches changes them, and the rerank is asked
    /// again and sees the new value.
    #[tokio::test]
    async fn the_same_list_is_reranked_once_and_a_changed_fact_is_reranked_again() {
        let dir = tempfile::tempdir().unwrap();
        let enc = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let store = SqliteStore::open(&dir.path().join("f.sqlite"))
            .unwrap()
            .with_encoder(enc.clone());
        seed_facts(&store).await;

        let q = "how much money";
        let first = store.search_facts_hybrid("global", q, 5).await.unwrap();
        let second = store.search_facts_hybrid("global", q, 5).await.unwrap();
        assert_eq!(first, second);
        assert_eq!(reranks(&enc), 1);

        store
            .put_fact(a_fact("campaign.budget", "4000 crowns of money", 9))
            .await
            .unwrap();
        let third = store.search_facts_hybrid("global", q, 5).await.unwrap();
        assert_eq!(reranks(&enc), 2, "the documents changed");
        assert_eq!(
            third.first().map(|f| f.value.clone()),
            Some(serde_json::json!("4000 crowns of money"))
        );
    }

    /// A call that failed is asked again next time, and its later answer is
    /// the one kept.
    #[tokio::test]
    async fn a_failed_call_is_not_kept() {
        let inner = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let memo = MemoEncoder::new(inner.clone());
        let q = vec!["how much money".to_string()];
        let docs = vec![
            "campaign budget 2000 crowns".to_string(),
            "user name".to_string(),
        ];

        inner
            .failures
            .store(1, std::sync::atomic::Ordering::Relaxed);
        assert!(memo.embed(&q, "query").await.is_err());
        let v = memo.embed(&q, "query").await.unwrap();
        assert_eq!(
            embeds(&inner),
            1,
            "the failure was not answered from memory"
        );
        assert_eq!(memo.embed(&q, "query").await.unwrap(), v);
        assert_eq!(embeds(&inner), 1, "the answer after it was kept");

        inner
            .failures
            .store(1, std::sync::atomic::Ordering::Relaxed);
        assert!(memo.rerank(&q[0], &docs, 2).await.is_err());
        let ranked = memo.rerank(&q[0], &docs, 2).await.unwrap();
        assert_eq!(reranks(&inner), 1);
        assert_eq!(memo.rerank(&q[0], &docs, 2).await.unwrap(), ranked);
        assert_eq!(reranks(&inner), 1);

        // Passages are never kept: the backfill and the write path count
        // their own requests.
        memo.embed(&q, "passage").await.unwrap();
        memo.embed(&q, "passage").await.unwrap();
        assert_eq!(embeds(&inner), 3);
    }

    /// The memory is bounded: past [`MEMO_ENTRIES`] newer questions, the
    /// oldest is asked again.
    #[tokio::test]
    async fn the_memo_keeps_the_last_answers_only() {
        let inner = std::sync::Arc::new(ScriptedEncoder::new("bge-m3"));
        let memo = MemoEncoder::new(inner.clone());
        for i in 0..=MEMO_ENTRIES {
            memo.embed(&[format!("question {i}")], "query")
                .await
                .unwrap();
        }
        assert_eq!(embeds(&inner), MEMO_ENTRIES + 1);
        memo.embed(&[format!("question {MEMO_ENTRIES}")], "query")
            .await
            .unwrap();
        assert_eq!(embeds(&inner), MEMO_ENTRIES + 1, "the newest is kept");
        memo.embed(&["question 0".to_string()], "query")
            .await
            .unwrap();
        assert_eq!(embeds(&inner), MEMO_ENTRIES + 2, "the oldest was dropped");
    }

    // ----- RC-3: a search stops waiting when its budget is spent ----------

    /// Facts and turns, embedded by a fast encoder, then reopened with
    /// `slow` on a budget of `budget_ms`: the only slow calls are the
    /// searches' own.
    async fn slow_store(
        slow: ScriptedEncoder,
        budget_ms: u64,
    ) -> (
        tempfile::TempDir,
        SqliteStore,
        SessionId,
        std::sync::Arc<ScriptedEncoder>,
    ) {
        let (dir, store, sid) =
            corpus_store(Some(std::sync::Arc::new(ScriptedEncoder::new("bge-m3"))));
        seed_facts(&store).await;
        fill(&store, &sid).await;
        store.backfill_embeddings(100).await.unwrap();
        drop(store);
        let slow = std::sync::Arc::new(slow);
        let store = SqliteStore::open(&dir.path().join("t.sqlite"))
            .unwrap()
            .with_encoder(slow.clone())
            .with_recall(Recall {
                coarse_k: 10,
                rerank_budget_ms: budget_ms,
            });
        (dir, store, sid, slow)
    }

    /// A 2 s call on a 50 ms budget, for both searches: each is back well
    /// under a second with the word-match list.
    async fn assert_back_within_budget(slow: ScriptedEncoder, what: &str) {
        let (_d, store, sid, _enc) = slow_store(slow, 50).await;
        let q = "what is our budget for the campaign";

        let lexical = store.search_facts("global", q, 5).await.unwrap();
        let started = std::time::Instant::now();
        let hybrid = store.search_facts_hybrid("global", q, 5).await.unwrap();
        let took = started.elapsed();
        assert_eq!(hybrid, lexical, "slow {what}, facts: the word-match list");
        assert!(took.as_millis() < 1000, "slow {what}, facts: {took:?}");

        let lexical = store.search_turns(&sid, q, 5).await.unwrap();
        let started = std::time::Instant::now();
        let hybrid = store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        let took = started.elapsed();
        assert_eq!(hybrid, lexical, "slow {what}, turns: the word-match list");
        assert!(took.as_millis() < 1000, "slow {what}, turns: {took:?}");
    }

    #[tokio::test]
    async fn a_slow_embedding_does_not_hold_a_search_past_its_budget() {
        assert_back_within_budget(
            ScriptedEncoder {
                embed_delay_ms: 2000,
                ..ScriptedEncoder::new("bge-m3")
            },
            "embedding",
        )
        .await;
    }

    #[tokio::test]
    async fn a_slow_rerank_does_not_hold_a_search_past_its_budget() {
        assert_back_within_budget(
            ScriptedEncoder {
                rerank_delay_ms: 2000,
                ..ScriptedEncoder::new("bge-m3")
            },
            "rerank",
        )
        .await;
    }

    /// The late call is not cancelled: it finishes after the search gave up,
    /// and the next search of the same question uses its answer. The budget
    /// is 200 ms, not 50, because the second search has to finish inside it
    /// to return the hybrid list.
    #[tokio::test]
    async fn a_late_answer_is_kept_for_the_next_search() {
        let (_d, store, sid, enc) = slow_store(
            ScriptedEncoder {
                embed_delay_ms: 1000,
                ..ScriptedEncoder::new("bge-m3")
            },
            200,
        )
        .await;
        let q = "how much money are we allowed to spend";
        let target = "our budget for the whole campaign is 2000 crowns";

        let lexical = store.search_turns(&sid, q, 5).await.unwrap();
        let first = store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        assert_eq!(first, lexical, "the embedding was late");
        assert_eq!(embeds(&enc), 0, "and had not answered yet");

        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        assert_eq!(embeds(&enc), 1, "the late call finished on its own");

        let second = store
            .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
            .await
            .unwrap();
        assert_eq!(embeds(&enc), 1, "the second search used the kept answer");
        assert_eq!(second.first().map(|h| h.text.as_str()), Some(target));
    }

    /// An encoder that panics on every call.
    struct PanickingEncoder;

    #[async_trait]
    impl nscore::TextEncoder for PanickingEncoder {
        fn model(&self) -> &str {
            "bge-m3"
        }
        async fn embed(&self, _texts: &[String], _kind: &str) -> Result<Vec<Vec<f32>>, StoreError> {
            panic!("the encoder panicked")
        }
        async fn rerank(
            &self,
            _query: &str,
            _docs: &[String],
            _k: usize,
        ) -> Result<Vec<(usize, f32)>, StoreError> {
            panic!("the encoder panicked")
        }
    }

    /// A panic inside the encoder costs the search its hybrid result, not the
    /// caller: both searches return the word-match list.
    #[tokio::test]
    async fn an_encoder_that_panics_falls_back_to_the_word_match_list() {
        let (dir, store, sid) =
            corpus_store(Some(std::sync::Arc::new(ScriptedEncoder::new("bge-m3"))));
        seed_facts(&store).await;
        fill(&store, &sid).await;
        store.backfill_embeddings(100).await.unwrap();
        drop(store);
        let store = SqliteStore::open(&dir.path().join("t.sqlite"))
            .unwrap()
            .with_encoder(std::sync::Arc::new(PanickingEncoder));

        let q = "what is our budget for the campaign";
        assert_eq!(
            store.search_facts_hybrid("global", q, 5).await.unwrap(),
            store.search_facts("global", q, 5).await.unwrap()
        );
        assert_eq!(
            store
                .search_turns_hybrid(std::slice::from_ref(&sid), q, 5)
                .await
                .unwrap(),
            store.search_turns(&sid, q, 5).await.unwrap()
        );
    }
}
