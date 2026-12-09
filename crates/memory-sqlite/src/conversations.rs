//! Conversations plan K2: the registry of a verified web customer's
//! conversations with one bot (3c), one row per conversation the customer
//! started, never deleted.
//!
//! The owner is the customer's default session, `{bot}/web/{sub}`, so every
//! row is per bot by construction. A conversation's id is `c{seq}`, where
//! `seq` counts the owner's rows, closed ones included, so an id is never
//! used twice. The default conversation has no row: `list` adds it.

use async_trait::async_trait;
use nscore::{
    ConversationCaps, ConversationId, ConversationRecord, ConversationState, Conversations, Opened,
    SessionId, StoreError, Timestamp,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::{io_err, SqliteStore};

const CREATE: &str = "CREATE TABLE IF NOT EXISTS conversations (
         owner        TEXT    NOT NULL,
         conversation TEXT    NOT NULL,
         seq          INTEGER NOT NULL,
         title        TEXT,
         created      INTEGER NOT NULL,
         state        TEXT    NOT NULL,
         closed_at    INTEGER,
         PRIMARY KEY (owner, conversation)
     );";

/// How many conversations the owner started in all, how many of them are
/// open, and the highest `seq` given so far, through the key's owner prefix.
const COUNTS: &str = "SELECT COUNT(*), COALESCE(SUM(state = ?2), 0), COALESCE(MAX(seq), 0)
     FROM conversations WHERE owner = ?1";

const INSERT: &str =
    "INSERT INTO conversations (owner, conversation, seq, title, created, state, closed_at)
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)";

/// The owner's open conversations.
const OPEN_ROWS: &str = "SELECT conversation, seq, title, created FROM conversations
     WHERE owner = ?1 AND state = ?2";

/// One conversation's state, through the key.
const STATE: &str = "SELECT state FROM conversations WHERE owner = ?1 AND conversation = ?2";

const CLOSE: &str = "UPDATE conversations SET state = ?3, closed_at = ?4
     WHERE owner = ?1 AND conversation = ?2 AND state = ?5";

/// When a session last logged anything: its newest event, one key read.
const LAST_ACTIVITY: &str = "SELECT at FROM events WHERE session_id = ?1 ORDER BY id DESC LIMIT 1";

impl SqliteStore {
    /// Creates the conversations table. Called from `open`.
    pub(crate) fn ensure_conversations(conn: &Connection) -> Result<(), StoreError> {
        conn.execute_batch(CREATE).map_err(io_err)
    }
}

/// `owner` as the registry's key, refused unless it is a customer's default
/// web session: any other id would build a session of the wrong shape.
fn owner_key(owner: &SessionId) -> Result<&str, StoreError> {
    if owner.web_owner().as_ref() == Some(owner) {
        Ok(&owner.0)
    } else {
        Err(StoreError::Io(format!(
            "conversations: {} is not a customer's default web session",
            owner.masked()
        )))
    }
}

/// The conversation id a row holds.
fn stored_id(text: &str) -> Result<ConversationId, StoreError> {
    ConversationId::parse(text)
        .ok_or_else(|| StoreError::Io(format!("conversations: unknown id {text:?}")))
}

/// The session of `owner`'s conversation `id`.
fn session_of(owner: &SessionId, id: &ConversationId) -> Result<SessionId, StoreError> {
    owner
        .in_conversation(id)
        .ok_or_else(|| StoreError::Io(format!("conversations: no session for {id}")))
}

/// The time of `session`'s newest event, `None` when it logged nothing.
fn last_activity(conn: &Connection, session: &SessionId) -> Result<Option<Timestamp>, StoreError> {
    conn.prepare_cached(LAST_ACTIVITY)
        .map_err(io_err)?
        .query_row([&session.0], |r| r.get::<_, u64>(0))
        .optional()
        .map(|at| at.map(Timestamp))
        .map_err(io_err)
}

#[async_trait]
impl Conversations for SqliteStore {
    async fn open(
        &self,
        owner: &SessionId,
        title: Option<&str>,
        now: Timestamp,
        caps: ConversationCaps,
    ) -> Result<Opened, StoreError> {
        let key = owner_key(owner)?;
        let mut conn = self.conn.lock().await;
        // Immediate: the counts and the insert are one write, also against
        // another process holding the same file.
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(io_err)?;
        let (total, open, seq): (u64, u64, u64) = tx
            .query_row(
                COUNTS,
                rusqlite::params![key, ConversationState::Open.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(io_err)?;
        // The total first: closing one would not help a customer there.
        if total >= caps.total as u64 {
            return Ok(Opened::TooMany { cap: caps.total });
        }
        if open >= caps.open as u64 {
            return Ok(Opened::TooManyOpen { cap: caps.open });
        }
        let seq = seq + 1;
        let id = stored_id(&format!("c{seq}"))?;
        let session = session_of(owner, &id)?;
        let state = ConversationState::Open;
        tx.execute(
            INSERT,
            rusqlite::params![key, id.as_str(), seq, title, now.0, state.as_str()],
        )
        .map_err(io_err)?;
        tx.commit().map_err(io_err)?;
        Ok(Opened::New(ConversationRecord {
            session,
            conversation: Some(id),
            title: title.map(str::to_owned),
            created: Some(now),
            last_activity: Some(now),
            state,
        }))
    }

    async fn list(&self, owner: &SessionId) -> Result<Vec<ConversationRecord>, StoreError> {
        let key = owner_key(owner)?;
        let conn = self.conn.lock().await;
        let rows: Vec<(String, u64, Option<String>, u64)> = conn
            .prepare_cached(OPEN_ROWS)
            .map_err(io_err)?
            .query_map(
                rusqlite::params![key, ConversationState::Open.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .map_err(io_err)?
            .collect::<Result<_, _>>()
            .map_err(io_err)?;
        let mut open = Vec::with_capacity(rows.len());
        for (text, seq, title, created) in rows {
            let id = stored_id(&text)?;
            let session = session_of(owner, &id)?;
            let created = Timestamp(created);
            let last = last_activity(&conn, &session)?.unwrap_or(created);
            let record = ConversationRecord {
                session,
                conversation: Some(id),
                title,
                created: Some(created),
                last_activity: Some(last),
                state: ConversationState::Open,
            };
            open.push((last, seq, record));
        }
        // Newest activity first; of two as recent, the later started.
        open.sort_by_key(|(last, seq, _)| std::cmp::Reverse((*last, *seq)));
        let default = ConversationRecord {
            session: owner.clone(),
            conversation: None,
            title: None,
            created: None,
            last_activity: last_activity(&conn, owner)?,
            state: ConversationState::Open,
        };
        Ok(std::iter::once(default)
            .chain(open.into_iter().map(|(_, _, record)| record))
            .collect())
    }

    async fn state(
        &self,
        owner: &SessionId,
        conversation: &ConversationId,
    ) -> Result<Option<ConversationState>, StoreError> {
        let key = owner_key(owner)?;
        let conn = self.conn.lock().await;
        let word: Option<String> = conn
            .prepare_cached(STATE)
            .map_err(io_err)?
            .query_row([key, conversation.as_str()], |r| r.get(0))
            .optional()
            .map_err(io_err)?;
        word.map(|w| {
            ConversationState::parse(&w)
                .ok_or_else(|| StoreError::Io(format!("conversations: unknown state {w:?}")))
        })
        .transpose()
    }

    async fn close(
        &self,
        owner: &SessionId,
        conversation: &ConversationId,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let key = owner_key(owner)?;
        let conn = self.conn.lock().await;
        let changed = conn
            .execute(
                CLOSE,
                rusqlite::params![
                    key,
                    conversation.as_str(),
                    ConversationState::Closed.as_str(),
                    now.0,
                    ConversationState::Open.as_str()
                ],
            )
            .map_err(io_err)?;
        Ok(changed > 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::{EventKind, EventLog, MemoryStore};

    const NOW: Timestamp = Timestamp(1_700_000_000_000);
    const CAPS: ConversationCaps = ConversationCaps {
        open: 20,
        total: 10_000,
    };

    fn owner(bot: &str, sub: &str) -> SessionId {
        SessionId::web(bot, sub)
    }

    fn c(text: &str) -> ConversationId {
        ConversationId::parse(text).expect("an id")
    }

    /// The id of a conversation `open` started.
    async fn start(store: &SqliteStore, owner: &SessionId, at: u64) -> ConversationId {
        match store
            .open(owner, None, Timestamp(at), CAPS)
            .await
            .expect("opened")
        {
            Opened::New(record) => record.conversation.expect("not the default"),
            other => panic!("not started: {other:?}"),
        }
    }

    /// Logs one line in `session`, which has logged nothing, at `at`.
    async fn said(store: &SqliteStore, session: &SessionId, at: u64) {
        let mut log = EventLog::new(session.clone());
        log.append(1, Timestamp(at), EventKind::UserSaid { text: "hi".into() });
        store.append(session, log.events()).await.expect("appended");
    }

    async fn ids(store: &SqliteStore, owner: &SessionId) -> Vec<Option<String>> {
        store
            .list(owner)
            .await
            .expect("listed")
            .into_iter()
            .map(|r| r.conversation.map(|id| id.as_str().to_owned()))
            .collect()
    }

    #[tokio::test]
    async fn ids_count_per_owner_and_bot() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        let u1 = owner("sales", "u1");
        let opened = store
            .open(&u1, Some("Order 1001"), NOW, CAPS)
            .await
            .expect("opened");
        assert_eq!(
            opened,
            Opened::New(ConversationRecord {
                session: SessionId("sales/web/u1/c1".into()),
                conversation: Some(c("c1")),
                title: Some("Order 1001".into()),
                created: Some(NOW),
                last_activity: Some(NOW),
                state: ConversationState::Open,
            })
        );
        assert_eq!(start(&store, &u1, 1).await, c("c2"));
        // Another customer of the same bot, and the same customer of another bot.
        assert_eq!(start(&store, &owner("sales", "u2"), 1).await, c("c1"));
        assert_eq!(start(&store, &owner("returns", "u1"), 1).await, c("c1"));
        assert_eq!(start(&store, &u1, 1).await, c("c3"));
    }

    #[tokio::test]
    async fn the_open_cap_refuses_and_stores_nothing() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        let u1 = owner("sales", "u1");
        let caps = ConversationCaps { open: 2, total: 10 };
        for _ in 0..2 {
            store.open(&u1, None, NOW, caps).await.expect("opened");
        }
        let refused = store.open(&u1, Some("third"), NOW, caps).await;
        assert_eq!(refused.expect("answered"), Opened::TooManyOpen { cap: 2 });
        assert_eq!(
            ids(&store, &u1).await,
            [None, Some("c2".into()), Some("c1".into())]
        );
        assert_eq!(store.state(&u1, &c("c3")).await.expect("read"), None);
        // Closing one makes room, and the refused attempt used no id.
        assert!(store.close(&u1, &c("c1"), NOW).await.expect("closed"));
        assert_eq!(start(&store, &u1, 1).await, c("c3"));
    }

    #[tokio::test]
    async fn a_closed_conversation_is_not_listed_and_reads_closed() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        let u1 = owner("sales", "u1");
        let c1 = start(&store, &u1, 1).await;
        let c2 = start(&store, &u1, 2).await;
        assert!(store.close(&u1, &c1, NOW).await.expect("closed"));
        assert_eq!(ids(&store, &u1).await, [None, Some("c2".into())]);
        let (store, u1) = (&store, &u1);
        let state = |id| async move { store.state(u1, &id).await.expect("read") };
        assert_eq!(state(c1.clone()).await, Some(ConversationState::Closed));
        assert_eq!(state(c2).await, Some(ConversationState::Open));
        assert_eq!(state(c("c9")).await, None);
        // A closed or unknown one is not closed again.
        assert!(!store.close(u1, &c1, NOW).await.expect("answered"));
        assert!(!store.close(u1, &c("c9"), NOW).await.expect("answered"));
    }

    /// Hazard 6: open, close, open gives `c2`.
    #[tokio::test]
    async fn a_closed_id_is_never_used_again() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        let u1 = owner("sales", "u1");
        let c1 = start(&store, &u1, 1).await;
        assert!(store.close(&u1, &c1, NOW).await.expect("closed"));
        assert_eq!(start(&store, &u1, 2).await, c("c2"));
    }

    #[tokio::test]
    async fn the_list_is_the_default_then_newest_activity_first() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        let u1 = owner("sales", "u1");
        // Nothing logged yet: the default has no activity, each other one its start.
        let c1 = start(&store, &u1, 100).await;
        let c2 = start(&store, &u1, 200).await;
        let c3 = start(&store, &u1, 300).await;
        let first = store.list(&u1).await.expect("listed");
        assert_eq!(first[0].last_activity, None);
        assert_eq!(
            ids(&store, &u1).await,
            [
                None,
                Some("c3".into()),
                Some("c2".into()),
                Some("c1".into())
            ]
        );
        // c1 talks last, c2 before it; c3 only started.
        said(&store, &u1, 50).await;
        said(&store, &session_of(&u1, &c2).expect("a session"), 400).await;
        said(&store, &session_of(&u1, &c1).expect("a session"), 500).await;
        let list = store.list(&u1).await.expect("listed");
        let order: Vec<_> = list
            .iter()
            .map(|r| (r.conversation.clone(), r.last_activity))
            .collect();
        assert_eq!(
            order,
            [
                (None, Some(Timestamp(50))),
                (Some(c1), Some(Timestamp(500))),
                (Some(c2), Some(Timestamp(400))),
                (Some(c3), Some(Timestamp(300))),
            ]
        );
        assert_eq!(list[0].session, u1);
        assert_eq!(list[0].state, ConversationState::Open);
    }

    #[tokio::test]
    async fn the_registry_survives_a_reopen() {
        let dir = tempfile::tempdir().expect("a dir");
        let path = dir.path().join("t.sqlite");
        let u1 = owner("sales", "u1");
        {
            let store = SqliteStore::open(&path).expect("a store");
            store
                .open(&u1, Some("kept"), NOW, CAPS)
                .await
                .expect("opened");
            let c2 = start(&store, &u1, 1).await;
            assert!(store.close(&u1, &c2, NOW).await.expect("closed"));
        }
        let store = SqliteStore::open(&path).expect("reopened");
        let list = store.list(&u1).await.expect("listed");
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].conversation, Some(c("c1")));
        assert_eq!(list[1].title.as_deref(), Some("kept"));
        assert_eq!(list[1].created, Some(NOW));
        assert_eq!(
            store.state(&u1, &c("c2")).await.expect("read"),
            Some(ConversationState::Closed)
        );
        assert_eq!(start(&store, &u1, 1).await, c("c3"));
    }

    /// Only a customer's default web session owns conversations.
    #[tokio::test]
    async fn only_a_default_web_session_is_an_owner() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        for id in [
            "sales/web/u1/c1",
            "local/shared/a",
            "sales/whatsapp/420777123456",
        ] {
            let not_owner = SessionId(id.into());
            assert!(
                store.open(&not_owner, None, NOW, CAPS).await.is_err(),
                "{id}"
            );
            assert!(store.list(&not_owner).await.is_err(), "{id}");
            assert!(store.state(&not_owner, &c("c1")).await.is_err(), "{id}");
            assert!(
                store.close(&not_owner, &c("c1"), NOW).await.is_err(),
                "{id}"
            );
        }
    }

    /// Every registry read and update, and the activity read, goes through a
    /// key (the insert has no plan):
    /// each plan line is a `SEARCH`, and none sorts in a temporary tree.
    #[tokio::test]
    async fn the_registry_statements_search_a_key() {
        let dir = tempfile::tempdir().expect("a dir");
        let store = SqliteStore::open(&dir.path().join("t.sqlite")).expect("a store");
        let conn = store.conn.lock().await;
        for (name, sql) in [
            ("open: the counts", COUNTS),
            ("list: the open rows", OPEN_ROWS),
            ("list: the last activity", LAST_ACTIVITY),
            ("state", STATE),
            ("close", CLOSE),
        ] {
            let mut stmt = conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("prepared");
            // Unbound values: the plan does not depend on them.
            let nulls = vec![rusqlite::types::Null; stmt.parameter_count()];
            let plan: Vec<String> = stmt
                .query_map(rusqlite::params_from_iter(nulls), |r| r.get::<_, String>(3))
                .expect("planned")
                .collect::<Result<_, _>>()
                .expect("read");
            println!("{name}: {plan:?}");
            assert!(!plan.is_empty(), "{name}");
            for line in &plan {
                assert!(line.starts_with("SEARCH"), "{name}: {plan:?}");
            }
        }
    }
}
