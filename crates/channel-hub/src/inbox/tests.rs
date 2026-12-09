//! D3: session messages through the inbox. The inbox here is a double that
//! keeps rows, their states and a conversation log of replies the way the
//! store does (one row per `(platform, message_id)`, a conversation per
//! `(platform, bot, customer)`, a reply marking the oldest handed-over row
//! whose turn holds it), so the hub's side is what is tested.

use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::Mutex;

use async_trait::async_trait;
use nscore::{Channel, GaveUp, InboxRow, InboxRowId, SessionId};

use super::*;

const T: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum St {
    Waiting,
    Queued,
    Done,
    GaveUp(GaveUp),
}

struct Kept {
    row: InboxRow,
    state: St,
    /// The reply of its turn, once a `replied` marked it.
    reply: Option<String>,
}

#[derive(Default)]
struct MemInbox {
    rows: Mutex<Vec<Kept>>,
    /// The conversation log: each session's replies, as the engine wrote
    /// them before sending.
    log: Mutex<Vec<(SessionId, String)>>,
    /// Each `claim`, in order.
    claims: Mutex<Vec<InboxRowId>>,
    /// How many times `replied` was called.
    replies: AtomicUsize,
    /// How many times `trim` was called.
    trims: AtomicUsize,
    /// While set, `receive` fails.
    broken: AtomicBool,
    /// When set, the next `claim` finds its turn already replied with this
    /// text, never marked (a crash between the two): `Claim::Resend`.
    resend: Mutex<Option<String>>,
}

/// The conversation a message is in, as the store keys it.
fn conversation(m: &InboxMessage) -> (String, String) {
    match &m.from {
        InboxFrom::Platform {
            platform, customer, ..
        } => (platform.clone(), customer.clone()),
        InboxFrom::Session { session, .. } => (SESSION_PLATFORM.to_string(), session.0.clone()),
    }
}

impl MemInbox {
    fn new() -> Arc<MemInbox> {
        Arc::new(MemInbox::default())
    }

    /// What the engine does before it sends a reply: writes it to the log.
    fn logged(&self, session: &SessionId, reply: &str) {
        self.log
            .lock()
            .unwrap()
            .push((session.clone(), reply.to_string()));
    }

    fn states(&self) -> Vec<St> {
        self.rows.lock().unwrap().iter().map(|k| k.state).collect()
    }

    fn ids(&self) -> Vec<String> {
        self.rows
            .lock()
            .unwrap()
            .iter()
            .map(|k| k.row.message.message_id.clone())
            .collect()
    }

    fn claims(&self) -> Vec<InboxRowId> {
        self.claims.lock().unwrap().clone()
    }

    fn reply_of(&self, n: usize) -> Option<String> {
        self.rows.lock().unwrap()[n].reply.clone()
    }

    /// What `requeue_inbox_for` does: every handed-over row waits again.
    fn requeue(&self) {
        for k in self.rows.lock().unwrap().iter_mut() {
            if k.state == St::Queued {
                k.state = St::Waiting;
            }
        }
    }
}

#[async_trait]
impl Inbox for MemInbox {
    async fn receive(&self, batch: &[InboxMessage], now: Timestamp) -> Result<usize, StoreError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(StoreError::Io("the disk is full".into()));
        }
        let mut rows = self.rows.lock().unwrap();
        let mut stored = 0;
        for m in batch {
            let known = rows.iter().any(|k| {
                conversation(&k.row.message).0 == conversation(m).0
                    && k.row.message.message_id == m.message_id
            });
            if !known {
                let id = InboxRowId(rows.len() as i64 + 1);
                rows.push(Kept {
                    row: InboxRow {
                        id,
                        message: m.clone(),
                        received: now,
                    },
                    state: St::Waiting,
                    reply: None,
                });
                stored += 1;
            }
        }
        Ok(stored)
    }

    async fn waiting(
        &self,
        platform: &str,
        bot: &str,
        after: Option<InboxRowId>,
        limit: usize,
    ) -> Result<Vec<InboxRow>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|k| {
                k.state == St::Waiting
                    && conversation(&k.row.message).0 == platform
                    && k.row.message.bot == bot
                    && after.is_none_or(|a| k.row.id > a)
            })
            .take(limit)
            .map(|k| k.row.clone())
            .collect())
    }

    async fn claim(
        &self,
        row: InboxRowId,
        _: &SessionId,
        _: Timestamp,
    ) -> Result<Claim, StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let kept = rows
            .iter_mut()
            .find(|k| k.row.id == row)
            .ok_or(StoreError::NotFound)?;
        if kept.state != St::Waiting {
            return Err(StoreError::Io(format!("row {} is not waiting", row.0)));
        }
        kept.state = St::Queued;
        self.claims.lock().unwrap().push(row);
        if let Some(text) = self.resend.lock().unwrap().take() {
            kept.reply = Some(text.clone());
            return Ok(Claim::Resend { text });
        }
        Ok(Claim::Run)
    }

    async fn replied(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
        session: &SessionId,
        text: &str,
        sent: Sent,
    ) -> Result<(), StoreError> {
        self.replies.fetch_add(1, Ordering::SeqCst);
        let in_log = self
            .log
            .lock()
            .unwrap()
            .iter()
            .any(|(s, r)| s == session && r == text);
        if !in_log {
            return Ok(());
        }
        let mut rows = self.rows.lock().unwrap();
        let oldest = rows.iter_mut().find(|k| {
            k.state == St::Queued
                && k.reply.is_none()
                && k.row.message.bot == bot
                && conversation(&k.row.message) == (platform.to_string(), customer.to_string())
        });
        if let Some(k) = oldest {
            k.reply = Some(text.to_string());
            k.state = match sent {
                Sent::Delivered => St::Done,
                Sent::Abandoned => St::GaveUp(GaveUp::ReplyNotDelivered),
            };
        }
        Ok(())
    }

    async fn settle(&self, row: InboxRowId, sent: Sent) -> Result<(), StoreError> {
        let mut rows = self.rows.lock().unwrap();
        let kept = rows
            .iter_mut()
            .find(|k| k.row.id == row)
            .ok_or(StoreError::NotFound)?;
        if sent == Sent::Delivered && kept.reply.is_some() {
            kept.state = St::Done;
        } else if kept.state == St::Queued && kept.reply.is_some() {
            // A `Claim::Resend` row's saved reply abandoned, as the store
            // marks it; a listed row abandoned again stays as it was.
            kept.state = St::GaveUp(GaveUp::ReplyNotDelivered);
        }
        Ok(())
    }

    async fn trim(&self, _: Timestamp) -> Result<usize, StoreError> {
        self.trims.fetch_add(1, Ordering::SeqCst);
        Ok(0)
    }

    async fn outcome(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<Outcome>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|k| {
                conversation(&k.row.message).0 == platform && k.row.message.message_id == message_id
            })
            .map(|k| match (k.state, &k.reply) {
                (St::Waiting, _) => Outcome::Waiting,
                (St::Queued, _) => Outcome::Running,
                (St::Done, reply) => Outcome::Answered {
                    text: reply.clone().unwrap_or_default(),
                },
                (St::GaveUp(GaveUp::ReplyNotDelivered), Some(text)) => {
                    Outcome::Answered { text: text.clone() }
                }
                (St::GaveUp(why), _) => Outcome::GaveUp(why),
            }))
    }

    async fn unseen_row(
        &self,
        platform: &str,
        message_id: &str,
    ) -> Result<Option<InboxRowId>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|k| {
                conversation(&k.row.message).0 == platform
                    && k.row.message.message_id == message_id
                    && k.state == St::GaveUp(GaveUp::ReplyNotDelivered)
                    && k.reply.is_some()
            })
            .map(|k| k.row.id))
    }

    async fn undelivered(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<Vec<(InboxRowId, String)>, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|k| {
                k.state == St::GaveUp(GaveUp::ReplyNotDelivered)
                    && k.row.message.bot == bot
                    && conversation(&k.row.message) == (platform.to_string(), customer.to_string())
            })
            .filter_map(|k| k.reply.clone().map(|r| (k.row.id, r)))
            .collect())
    }

    async fn unfinished(
        &self,
        platform: &str,
        bot: &str,
        customer: &str,
    ) -> Result<usize, StoreError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|k| {
                matches!(k.state, St::Waiting | St::Queued)
                    && k.row.message.bot == bot
                    && conversation(&k.row.message) == (platform.to_string(), customer.to_string())
            })
            .count())
    }

    /// As the store does: the duplicate, then the conversation's count,
    /// then a web owner's count over its sessions, and the row stored, all
    /// under the one lock.
    async fn receive_capped(
        &self,
        message: &InboxMessage,
        now: Timestamp,
        caps: nscore::SessionCaps,
    ) -> Result<nscore::Received, StoreError> {
        if self.broken.load(Ordering::SeqCst) {
            return Err(StoreError::Io("the disk is full".into()));
        }
        let mut rows = self.rows.lock().unwrap();
        let (platform, customer) = conversation(message);
        let known = rows.iter().any(|k| {
            conversation(&k.row.message).0 == platform
                && k.row.message.message_id == message.message_id
        });
        if known {
            return Ok(nscore::Received::Duplicate);
        }
        let unfinished = |of: &dyn Fn(&str) -> bool| {
            rows.iter()
                .filter(|k| {
                    let (p, c) = conversation(&k.row.message);
                    matches!(k.state, St::Waiting | St::Queued)
                        && k.row.message.bot == message.bot
                        && p == platform
                        && of(&c)
                })
                .count()
        };
        if unfinished(&|c| c == customer) >= caps.session {
            return Ok(nscore::Received::SessionFull);
        }
        let owner = match &message.from {
            InboxFrom::Session { session, .. } => session.web_owner(),
            InboxFrom::Platform { .. } => None,
        };
        if let Some(owner) = owner {
            let under = |c: &str| {
                c.strip_prefix(owner.0.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            };
            if unfinished(&under) >= caps.owner {
                return Ok(nscore::Received::OwnerFull);
            }
        }
        let id = InboxRowId(rows.len() as i64 + 1);
        rows.push(Kept {
            row: InboxRow {
                id,
                message: message.clone(),
                received: now,
            },
            state: St::Waiting,
            reply: None,
        });
        Ok(nscore::Received::Stored)
    }
}

fn u1() -> SessionId {
    SessionId("acme/web/u1".into())
}

fn hi(session: &SessionId, text: &str) -> Incoming {
    Incoming::text(session.clone(), text.into())
}

/// A hub with `inbox`, an ingress held open and acme's queue opened.
fn hub_with(inbox: &Arc<MemInbox>) -> (Arc<Hub>, crate::Ingress, Arc<crate::BotChannel>) {
    let hub = Hub::with_inbox(inbox.clone());
    let ingress = hub.ingress();
    let acme = hub.open("acme").expect("a queue");
    (hub, ingress, acme)
}

async fn next(channel: &crate::BotChannel) -> Incoming {
    tokio::time::timeout(T, channel.recv())
        .await
        .expect("in time")
        .expect("a message")
}

/// Waits, up to the deadline, until `done` holds.
async fn until(what: &str, done: impl Fn() -> bool) {
    tokio::time::timeout(T, async {
        while !done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// Plays the engine for one turn: the reply goes to the log, then out.
async fn answer(inbox: &MemInbox, acme: &crate::BotChannel, session: &SessionId, text: &str) {
    inbox.logged(session, text);
    let _ = acme
        .send_reply(
            session,
            &nscore::chat::Reply::text(text.to_string()),
            &nscore::chat::Labels::default(),
        )
        .await;
}

async fn stored(hub: &Hub, via: Via, session: &SessionId, text: &str) -> String {
    match hub.take_in("acme", via, hi(session, text), None).await {
        Ok(TakenIn::Stored { message_id }) => message_id,
        other => panic!("not stored: {other:?}"),
    }
}

/// A message taken in is stored before it runs, under a minted id of its
/// session, runs once, and its row is done once a window took the reply.
#[tokio::test]
async fn a_message_taken_in_runs_once_and_its_row_is_done() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let (_window, mut replies) = hub.attach(&u1());
    let id = stored(&hub, Via::Web, &u1(), "hello").await;
    assert!(id.starts_with("acme/web/u1:h:"), "{id}");
    assert_eq!(inbox.states(), [St::Waiting], "stored before it runs");

    assert!(hub.start_session_pump("acme"));
    assert_eq!(next(&acme).await.text, "hello");
    answer(&inbox, &acme, &u1(), "hi there").await;
    assert_eq!(
        replies.try_recv().map(|o| o.reply.text.clone()).ok(),
        Some("hi there".to_string())
    );
    assert_eq!(inbox.states(), [St::Done]);

    // The next message is what the queue gives next: the first did not run
    // again.
    stored(&hub, Via::Web, &u1(), "again").await;
    assert_eq!(next(&acme).await.text, "again");
    assert_eq!(inbox.claims(), [InboxRowId(1), InboxRowId(2)]);
}

/// With no window holding the session, the reply marks its row given up as
/// not delivered, and the inbox lists that reply for the next window (D6).
#[tokio::test]
async fn with_no_window_the_reply_is_abandoned_and_listed_undelivered() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    stored(&hub, Via::Http, &u1(), "hello").await;
    assert!(hub.start_session_pump("acme"));
    assert_eq!(next(&acme).await.text, "hello");

    answer(&inbox, &acme, &u1(), "nobody saw this").await;
    assert_eq!(inbox.states(), [St::GaveUp(GaveUp::ReplyNotDelivered)]);
    assert_eq!(
        inbox
            .undelivered(SESSION_PLATFORM, "acme", &u1().0)
            .await
            .expect("read"),
        [(InboxRowId(1), "nobody saw this".to_string())]
    );
}

/// S9: after a crash, a row whose turn already replied is not run again: its
/// saved reply goes to the window once and the row is done.
#[tokio::test]
async fn a_saved_reply_goes_to_the_window_once_and_its_row_is_done() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let (_window, mut replies) = hub.attach(&u1());
    stored(&hub, Via::Web, &u1(), "hello").await;
    *inbox.resend.lock().unwrap() = Some("saved reply".into());
    assert!(hub.start_session_pump("acme"));

    until("the row done", || inbox.states() == [St::Done]).await;
    assert_eq!(
        replies.try_recv().map(|o| o.reply.text.clone()).ok(),
        Some("saved reply".to_string())
    );
    assert!(replies.try_recv().is_err(), "sent once");
    // The turn did not run: the next message is what the queue gives first.
    stored(&hub, Via::Web, &u1(), "again").await;
    assert_eq!(next(&acme).await.text, "again");
}

/// S9: with no window, the saved reply is settled abandoned, and the next
/// window to attach is given it.
#[tokio::test]
async fn with_no_window_a_saved_reply_is_abandoned_and_given_to_the_next_window() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    stored(&hub, Via::Http, &u1(), "hello").await;
    *inbox.resend.lock().unwrap() = Some("saved reply".into());
    assert!(hub.start_session_pump("acme"));

    until("the row abandoned", || {
        inbox.states() == [St::GaveUp(GaveUp::ReplyNotDelivered)]
    })
    .await;
    let (window, _replies) = hub.attach(&u1());
    assert_eq!(
        window.missed_replies("acme").await.expect("read"),
        [(InboxRowId(1), "saved reply".to_string())]
    );
    window
        .replayed(InboxRowId(1), Sent::Delivered)
        .await
        .expect("reported");
    assert_eq!(inbox.states(), [St::Done]);
}

/// A "Said" line goes out through `send` and marks no row: the inbox is not
/// even asked.
#[tokio::test]
async fn a_said_line_marks_nothing() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let (_window, mut replies) = hub.attach(&u1());
    stored(&hub, Via::Web, &u1(), "hello").await;
    assert!(hub.start_session_pump("acme"));
    assert_eq!(next(&acme).await.text, "hello");

    inbox.logged(&u1(), "Said: one moment");
    acme.send(&u1(), "Said: one moment")
        .await
        .expect("the window took it");
    assert!(replies.try_recv().is_ok(), "the window got the line");
    assert_eq!(inbox.replies.load(Ordering::SeqCst), 0);
    assert_eq!(inbox.states(), [St::Queued]);
}

/// A hub with no inbox hands a message straight to the bot's queue, answer
/// and all, and has no session pump to start.
#[tokio::test]
async fn a_hub_with_no_inbox_hands_over_as_before() {
    let hub = Hub::new();
    let _ingress = hub.ingress();
    let acme = hub.open("acme").expect("a queue");
    let pressed = Incoming {
        answer: Some(nscore::chat::Answer {
            element: nscore::chat::ElementId("e1".into()),
            given: nscore::chat::Given::Choice("yes".into()),
        }),
        ..hi(&u1(), "Yes")
    };
    let taken = hub
        .take_in("acme", Via::Tcp, pressed.clone(), Some("c1"))
        .await
        .expect("handed over");
    assert_eq!(taken, TakenIn::HandedOver);
    assert_eq!(next(&acme).await, pressed);
    assert!(!hub.start_session_pump("acme"));
}

/// The 33rd unfinished message of one session is refused as busy, and
/// nothing of it is stored.
#[tokio::test]
async fn the_33rd_unfinished_message_is_refused_and_nothing_is_stored() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    for n in 0..UNFINISHED_CAP {
        stored(&hub, Via::Web, &u1(), &format!("m{n}")).await;
    }
    let refused = hub
        .take_in("acme", Via::Http, hi(&u1(), "one too many"), Some("x"))
        .await;
    assert!(matches!(refused, Err(TakeInError::Busy)), "{refused:?}");
    assert_eq!(inbox.states().len(), UNFINISHED_CAP);
}

/// `{bot}/web/{sub}` and its conversation `c`.
fn in_conversation(owner: &SessionId, c: &str) -> SessionId {
    let c = nscore::ConversationId::parse(c).expect("a conversation id");
    owner.in_conversation(&c).expect("a default web id")
}

/// Fills `session` with `n` unfinished messages.
async fn fill(hub: &Hub, session: &SessionId, n: usize) {
    for i in 0..n {
        stored(hub, Via::Web, session, &format!("m{i}")).await;
    }
}

/// S1: the default conversation and c1 at 32 each hold the customer's 64,
/// so the first message in c2, a session with room, is refused for the
/// customer, and nothing of it is stored.
#[tokio::test]
async fn the_65th_unfinished_message_over_three_conversations_is_customer_busy() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    fill(&hub, &u1(), UNFINISHED_CAP).await;
    fill(&hub, &in_conversation(&u1(), "c1"), UNFINISHED_CAP).await;
    let refused = hub
        .take_in(
            "acme",
            Via::Http,
            hi(&in_conversation(&u1(), "c2"), "one too many"),
            Some("x"),
        )
        .await;
    assert!(
        matches!(refused, Err(TakeInError::CustomerBusy)),
        "{refused:?}"
    );
    assert_eq!(inbox.states().len(), OWNER_UNFINISHED_CAP);
}

/// The 33rd message in one conversation is still refused as the session's
/// busy, even when the customer is at their cap too: the session is counted
/// first.
#[tokio::test]
async fn the_33rd_in_one_conversation_is_still_busy_when_the_customer_is_full() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let c1 = in_conversation(&u1(), "c1");
    fill(&hub, &u1(), UNFINISHED_CAP).await;
    fill(&hub, &c1, UNFINISHED_CAP).await;
    let refused = hub
        .take_in("acme", Via::Web, hi(&c1, "one too many"), None)
        .await;
    assert!(matches!(refused, Err(TakeInError::Busy)), "{refused:?}");
    assert_eq!(inbox.states().len(), OWNER_UNFINISHED_CAP);
}

/// A shared session's id is client-named and may hold `/`, so it has no
/// owner: sessions under one shared prefix are never counted together, and
/// the 65th message under `acme/shared/a` is stored.
#[tokio::test]
async fn a_shared_session_is_never_counted_by_prefix() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    fill(&hub, &SessionId("acme/shared/a".into()), UNFINISHED_CAP).await;
    fill(&hub, &SessionId("acme/shared/a/b".into()), UNFINISHED_CAP).await;
    stored(
        &hub,
        Via::Web,
        &SessionId("acme/shared/a/c".into()),
        "the 65th",
    )
    .await;
    assert_eq!(inbox.states().len(), 2 * UNFINISHED_CAP + 1);
}

/// A client id sent twice is stored once, under the session's id for it, and
/// the second try is reported as a retry with what became of the first.
#[tokio::test]
async fn a_retried_client_id_is_stored_once_and_reported_as_a_retry() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let first = hub
        .take_in("acme", Via::Http, hi(&u1(), "order"), Some("r1"))
        .await
        .expect("stored");
    let id = "acme/web/u1:c:r1".to_string();
    assert_eq!(
        first,
        TakenIn::Stored {
            message_id: id.clone()
        }
    );
    let retry = hub
        .take_in("acme", Via::Http, hi(&u1(), "order"), Some("r1"))
        .await
        .expect("a retry");
    assert_eq!(
        retry,
        TakenIn::Retry {
            message_id: id.clone(),
            outcome: Outcome::Waiting
        }
    );
    assert_eq!(inbox.ids(), [id]);
}

/// Two sessions sending the same client id each have their message stored.
#[tokio::test]
async fn two_sessions_equal_client_ids_are_both_taken_in() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let u2 = SessionId("acme/web/u2".into());
    for session in [u1(), u2] {
        let taken = hub
            .take_in("acme", Via::Http, hi(&session, "hi"), Some("1"))
            .await
            .expect("stored");
        assert!(matches!(taken, TakenIn::Stored { .. }), "{taken:?}");
    }
    assert_eq!(inbox.ids(), ["acme/web/u1:c:1", "acme/web/u2:c:1"]);
}

/// One session's messages from a window, a socket and a request reach the
/// bot's queue in the order they were stored.
#[tokio::test]
async fn one_sessions_rows_reach_the_queue_in_order_across_ways_in() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let ways = [Via::Web, Via::Tcp, Via::Web, Via::Http, Via::Tcp];
    for (n, via) in ways.into_iter().enumerate() {
        stored(&hub, via, &u1(), &format!("m{n}")).await;
    }
    assert!(hub.start_session_pump("acme"));
    for n in 0..ways.len() {
        let got = next(&acme).await;
        assert_eq!((got.session, got.text), (u1(), format!("m{n}")));
    }
}

/// M3 for session pumps: a stopped idle pump ends and leaves the map, and a
/// new one reads from the first waiting row, so a row the old one handed
/// over and that was put back is handed over again.
#[tokio::test]
async fn a_stopped_session_pump_leaves_the_map_and_a_new_one_reads_from_the_first_row() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    stored(&hub, Via::Web, &u1(), "hello").await;
    assert!(hub.start_session_pump("acme"));
    assert_eq!(next(&acme).await.text, "hello");
    let old = hub.session_pumps().get("acme").cloned().expect("a pump");

    assert!(hub.stop_session_pump("acme"));
    assert!(hub.session_pumps().get("acme").is_none(), "out at once");
    until("the old pump to end", || Arc::strong_count(&old) == 1).await;

    inbox.requeue();
    assert!(hub.start_session_pump("acme"));
    let new = hub
        .session_pumps()
        .get("acme")
        .cloned()
        .expect("a new pump");
    assert!(!Arc::ptr_eq(&old, &new));
    assert_eq!(next(&acme).await.text, "hello", "read from the first row");
    assert_eq!(inbox.claims(), [InboxRowId(1), InboxRowId(1)]);
}

/// Hazard 11: a window's message and a request's on one session, stored
/// together, run in that order and each reply marks its own row.
#[tokio::test]
async fn hazard_11_a_window_and_a_request_on_one_session_run_in_order() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let (_window, _replies) = hub.attach(&u1());
    stored(&hub, Via::Web, &u1(), "from the window").await;
    stored(&hub, Via::Http, &u1(), "from the request").await;
    assert!(hub.start_session_pump("acme"));

    assert_eq!(next(&acme).await.text, "from the window");
    answer(&inbox, &acme, &u1(), "to the window").await;
    assert_eq!(next(&acme).await.text, "from the request");
    answer(&inbox, &acme, &u1(), "to the request").await;

    assert_eq!(inbox.states(), [St::Done, St::Done]);
    assert_eq!(inbox.reply_of(0).as_deref(), Some("to the window"));
    assert_eq!(inbox.reply_of(1).as_deref(), Some("to the request"));
}

/// A bot with no queue, never opened or closed for a removal, is refused
/// before anything is stored.
#[tokio::test]
async fn a_bot_with_no_queue_is_refused_and_nothing_is_stored() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let globex = SessionId("globex/web/u1".into());
    let refused = hub
        .take_in("globex", Via::Web, hi(&globex, "hi"), None)
        .await;
    assert!(matches!(refused, Err(TakeInError::NoQueue)), "{refused:?}");
    assert!(hub.close_queue("acme"));
    let refused = hub.take_in("acme", Via::Web, hi(&u1(), "hi"), None).await;
    assert!(matches!(refused, Err(TakeInError::NoQueue)), "{refused:?}");
    assert!(inbox.states().is_empty());
}

/// A store that fails is a typed refusal, not a message taken in.
#[tokio::test]
async fn a_store_failure_is_refused_as_such() {
    let inbox = MemInbox::new();
    inbox.broken.store(true, Ordering::SeqCst);
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let refused = hub.take_in("acme", Via::Web, hi(&u1(), "hi"), None).await;
    assert!(matches!(refused, Err(TakeInError::Store(_))), "{refused:?}");
}

/// S11: a session pump starts the trim, so it runs with no platform
/// endpoint in the process.
#[tokio::test]
async fn a_session_pump_starts_the_trim() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    assert!(hub.start_session_pump("acme"));
    until("the trim", || inbox.trims.load(Ordering::SeqCst) >= 1).await;
}

/// Takes in `text` on `session` under client id `client`, expecting it
/// stored, and returns its id.
async fn stored_as(hub: &Hub, session: &SessionId, client: &str, text: &str) -> String {
    match hub
        .take_in("acme", Via::Http, hi(session, text), Some(client))
        .await
    {
        Ok(TakenIn::Stored { message_id }) => message_id,
        other => panic!("not stored: {other:?}"),
    }
}

/// The reviewer's collision: sub `u1` with client id `z:c:w` and sub
/// `u1:c:z` with client id `w` are two messages, stored as two rows, and a
/// retry of each is answered with its own reply.
#[tokio::test]
async fn colon_in_a_sub_and_a_client_id_store_two_rows_each_with_its_own_reply() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let other = SessionId("acme/web/u1:c:z".into());
    let first = stored_as(&hub, &u1(), "z:c:w", "first order").await;
    let second = stored_as(&hub, &other, "w", "second order").await;
    assert_ne!(first, second);
    assert_eq!(inbox.ids(), [first, second]);

    assert!(hub.start_session_pump("acme"));
    let got = next(&acme).await;
    assert_eq!((got.session, got.text.as_str()), (u1(), "first order"));
    answer(&inbox, &acme, &u1(), "reply to u1").await;
    let got = next(&acme).await;
    assert_eq!(
        (got.session, got.text.as_str()),
        (other.clone(), "second order")
    );
    answer(&inbox, &acme, &other, "reply to u1:c:z").await;

    for (session, client, reply) in [
        (u1(), "z:c:w", "reply to u1"),
        (other, "w", "reply to u1:c:z"),
    ] {
        let retry = hub
            .take_in("acme", Via::Http, hi(&session, "again"), Some(client))
            .await
            .expect("a retry");
        assert!(
            matches!(
                &retry,
                TakenIn::Retry { outcome: Outcome::Answered { text }, .. } if text == reply
            ),
            "{retry:?}"
        );
    }
    assert_eq!(inbox.states().len(), 2, "the retries stored nothing");
}

/// A client id crafted from a minted one can never land on the minted row:
/// the client id that collided under the old shape is stored as its own row.
#[tokio::test]
async fn a_crafted_client_id_cannot_collide_with_a_minted_id() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let crafted_session = SessionId("acme/web/u1:c:y".into());
    let minted_id = stored(&hub, Via::Web, &crafted_session, "minted").await;
    let minted = minted_id.rsplit(':').next().expect("a minted part");
    // Under the old shape both were `acme/web/u1:c:y:h:{minted}`.
    for client in [
        format!("y:h:{minted}"),
        minted.to_string(),
        minted_id.clone(),
    ] {
        let id = stored_as(&hub, &u1(), &client, "crafted").await;
        assert_ne!(id, minted_id, "{client}");
    }
    assert_eq!(inbox.states().len(), 4);
}

/// Shared-token session names holding `:c:`, `/` or `%` do not collide with
/// one another's client ids.
#[tokio::test]
async fn shared_session_names_with_separators_do_not_collide() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let pairs = [
        ("acme/shared/a:c:b", "x"),
        ("acme/shared/a", "b:c:x"),
        ("acme/shared/a/b:c:x", "y"),
        ("acme/shared/a/b", "x:c:y"),
        ("acme/shared/a%3Ab", "x"),
        ("acme/shared/a:b", "x"),
        ("acme/shared/a%3Ab:ec:x", "y"),
        ("acme/shared/a%253Ab", "x"),
    ];
    let mut ids = Vec::new();
    for (session, client) in pairs {
        ids.push(stored_as(&hub, &SessionId(session.into()), client, "hi").await);
    }
    let distinct: std::collections::HashSet<_> = ids.iter().collect();
    assert_eq!(distinct.len(), pairs.len(), "{ids:?}");
    assert_eq!(inbox.ids(), ids);
}

/// A row stored under the old, unescaped shape is never taken for another
/// session's retry.
#[tokio::test]
async fn an_old_shape_row_is_never_read_as_another_sessions_retry() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let old = |session: &str, id: &str| InboxMessage {
        bot: "acme".into(),
        message_id: id.into(),
        from: InboxFrom::Session {
            via: Via::Http,
            session: SessionId(session.into()),
        },
        text: "old".into(),
        answer: None,
        at: 0,
    };
    let rows = [
        old("acme/web/u1", "acme/web/u1:c:z:c:w"),
        old("acme/shared/a%3Ab", "acme/shared/a%3Ab:c:x"),
    ];
    assert_eq!(inbox.receive(&rows, Timestamp(0)).await.expect("stored"), 2);
    stored_as(&hub, &SessionId("acme/web/u1:c:z".into()), "w", "new").await;
    stored_as(&hub, &SessionId("acme/shared/a:b".into()), "x", "new").await;
    assert_eq!(inbox.states().len(), 4);
}

/// K5b, hazard 5: a message taken in after its conversation was released is
/// refused as `Released`, and nothing of it is stored.
#[tokio::test]
async fn a_message_taken_in_after_the_release_is_refused_and_nothing_is_stored() {
    let inbox = MemInbox::new();
    let (hub, _ingress, _acme) = hub_with(&inbox);
    let c1 = in_conversation(&u1(), "c1");
    hub.release_session(&c1);
    let refused = hub
        .take_in("acme", Via::Http, hi(&c1, "after the close"), Some("m1"))
        .await;
    assert!(matches!(refused, Err(TakeInError::Released)), "{refused:?}");
    assert_eq!(inbox.states(), []);
    stored(&hub, Via::Web, &u1(), "the default is not closed").await;
}

/// K5b, hazard 5: a message waiting when its conversation is closed still
/// runs; its reply goes to the log and to no window, the closed one's
/// included.
#[tokio::test]
async fn a_waiting_row_of_a_released_session_runs_and_nothing_is_sent() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let c1 = in_conversation(&u1(), "c1");
    let (_window, mut replies) = hub.attach(&c1);
    stored(&hub, Via::Web, &c1, "before the close").await;
    assert_eq!(hub.release_session(&c1), 1);

    assert!(hub.start_session_pump("acme"));
    let ran = next(&acme).await;
    assert_eq!(
        (ran.session, ran.text.as_str()),
        (c1.clone(), "before the close")
    );
    answer(&inbox, &acme, &c1, "into the log").await;
    assert!(
        matches!(
            replies.try_recv(),
            Err(mpsc::error::TryRecvError::Disconnected)
        ),
        "the closed window was sent nothing"
    );
    assert_eq!(inbox.states(), [St::GaveUp(GaveUp::ReplyNotDelivered)]);
}

/// K5b (one-process D6): a closed conversation's missed replies are never
/// given to a window, though the inbox still lists them.
#[tokio::test]
async fn a_released_session_lists_no_missed_replies() {
    let inbox = MemInbox::new();
    let (hub, _ingress, acme) = hub_with(&inbox);
    let c1 = in_conversation(&u1(), "c1");
    stored(&hub, Via::Http, &c1, "hello").await;
    assert!(hub.start_session_pump("acme"));
    next(&acme).await;
    answer(&inbox, &acme, &c1, "nobody saw this").await;
    assert_eq!(
        inbox
            .undelivered(SESSION_PLATFORM, "acme", &c1.0)
            .await
            .expect("read")
            .len(),
        1
    );

    hub.release_session(&c1);
    let (late, _rx) = hub.attach(&c1);
    assert_eq!(late.missed_replies("acme").await.expect("read"), []);
}
