//! D6 at the hub: which window is given a missed reply, and when it may read.
//! The inbox here keeps only what these tests need: the replies nobody saw,
//! each done or not, and a `replied` that can be held part way.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use nscore::chat::{Labels, Reply};
use nscore::{
    Channel, Claim, Inbox, InboxMessage, InboxRow, InboxRowId, Outcome, Sent, SessionId,
    StoreError, Timestamp,
};
use tokio::sync::Semaphore;

use crate::hub::Hub;

const T: Duration = Duration::from_secs(5);

/// Replies nobody saw, by row; a `replied` that waits for a permit when
/// `held` is set, then lists an abandoned reply as a new row; an
/// `undelivered` that waits for a permit when `read_held` is set.
#[derive(Default)]
struct Missed {
    /// Each row's reply and whether it is done.
    rows: Mutex<Vec<(InboxRowId, String, bool)>>,
    /// How many `replied` calls have started.
    replying: AtomicUsize,
    held: Option<Semaphore>,
    /// How many `undelivered` reads have started.
    reads: AtomicUsize,
    read_held: Option<Semaphore>,
}

impl Missed {
    fn with(replies: &[&str]) -> Arc<Missed> {
        let rows = replies
            .iter()
            .enumerate()
            .map(|(n, r)| (InboxRowId(n as i64 + 1), r.to_string(), false))
            .collect();
        Arc::new(Missed {
            rows: Mutex::new(rows),
            ..Missed::default()
        })
    }

    fn done(&self) -> Vec<bool> {
        self.rows.lock().unwrap().iter().map(|r| r.2).collect()
    }
}

#[async_trait]
impl Inbox for Missed {
    async fn receive(&self, _: &[InboxMessage], _: Timestamp) -> Result<usize, StoreError> {
        Ok(0)
    }
    async fn waiting(
        &self,
        _: &str,
        _: &str,
        _: Option<InboxRowId>,
        _: usize,
    ) -> Result<Vec<InboxRow>, StoreError> {
        Ok(Vec::new())
    }
    async fn claim(&self, _: InboxRowId, _: &SessionId, _: Timestamp) -> Result<Claim, StoreError> {
        Err(StoreError::NotFound)
    }
    async fn replied(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &SessionId,
        text: &str,
        sent: Sent,
    ) -> Result<(), StoreError> {
        self.replying.fetch_add(1, Ordering::SeqCst);
        if let Some(held) = &self.held {
            held.acquire()
                .await
                .map_err(|e| StoreError::Io(e.to_string()))?
                .forget();
        }
        if sent == Sent::Abandoned {
            let mut rows = self.rows.lock().unwrap();
            let id = InboxRowId(rows.len() as i64 + 1);
            rows.push((id, text.to_string(), false));
        }
        Ok(())
    }
    async fn settle(&self, row: InboxRowId, sent: Sent) -> Result<(), StoreError> {
        if sent == Sent::Delivered {
            for r in self.rows.lock().unwrap().iter_mut() {
                if r.0 == row {
                    r.2 = true;
                }
            }
        }
        Ok(())
    }
    async fn trim(&self, _: Timestamp) -> Result<usize, StoreError> {
        Ok(0)
    }
    async fn outcome(&self, _: &str, _: &str) -> Result<Option<Outcome>, StoreError> {
        Ok(None)
    }
    async fn unseen_row(&self, _: &str, _: &str) -> Result<Option<InboxRowId>, StoreError> {
        Ok(None)
    }
    async fn undelivered(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<Vec<(InboxRowId, String)>, StoreError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if let Some(held) = &self.read_held {
            held.acquire()
                .await
                .map_err(|e| StoreError::Io(e.to_string()))?
                .forget();
        }
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| !r.2)
            .map(|r| (r.0, r.1.clone()))
            .collect())
    }
    async fn unfinished(&self, _: &str, _: &str, _: &str) -> Result<usize, StoreError> {
        Ok(0)
    }
    /// Stores nothing, as `receive` here.
    async fn receive_capped(
        &self,
        _: &InboxMessage,
        _: Timestamp,
        _: nscore::SessionCaps,
    ) -> Result<nscore::Received, StoreError> {
        Ok(nscore::Received::Duplicate)
    }
}

fn u1() -> SessionId {
    SessionId("acme/web/u1".into())
}

/// A row listed to one window is not listed to a second one attaching at
/// the same moment; reported not sent, it is listed to the next window, and
/// reported sent, to none.
#[tokio::test]
async fn a_missed_reply_listed_to_one_window_is_listed_to_no_other_until_reported() {
    let inbox = Missed::with(&["nobody saw this"]);
    let hub = Hub::with_inbox(inbox.clone());
    let (first, _a) = hub.attach(&u1());
    let (second, _b) = hub.attach(&u1());

    let listed = first.missed_replies("acme").await.expect("read");
    assert_eq!(listed, [(InboxRowId(1), "nobody saw this".to_string())]);
    assert!(second
        .missed_replies("acme")
        .await
        .expect("read")
        .is_empty());

    first
        .replayed(InboxRowId(1), Sent::Abandoned)
        .await
        .expect("reported");
    assert_eq!(second.missed_replies("acme").await.expect("read"), listed);
    second
        .replayed(InboxRowId(1), Sent::Delivered)
        .await
        .expect("reported");
    assert_eq!(inbox.done(), [true]);

    let (third, _c) = hub.attach(&u1());
    assert!(third.missed_replies("acme").await.expect("read").is_empty());
}

/// Hazard 13 at the hub: a reply that found no window and is being marked
/// when a window attaches is listed to that window once the mark lands,
/// not read past while it is in flight.
#[tokio::test]
async fn a_window_attaching_while_a_reply_is_marked_reads_after_the_mark() {
    let inbox = Arc::new(Missed {
        held: Some(Semaphore::new(0)),
        ..Missed::default()
    });
    let hub = Hub::with_inbox(inbox.clone());
    let _ingress = hub.ingress();
    let acme = hub.open("acme").expect("a queue");

    let replying = tokio::spawn(async move {
        acme.send_reply(&u1(), &Reply::text("in flight".into()), &Labels::default())
            .await
    });
    tokio::time::timeout(T, async {
        while inbox.replying.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the reply is being marked");

    let (window, mut live) = hub.attach(&u1());
    let mut reading = tokio::spawn(async move {
        let listed = window.missed_replies("acme").await;
        (window, listed)
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut reading)
            .await
            .is_err(),
        "the read waits for the mark"
    );
    if let Some(held) = &inbox.held {
        held.add_permits(1);
    }
    let (_window, listed) = tokio::time::timeout(T, reading)
        .await
        .expect("in time")
        .expect("joined");
    assert_eq!(
        listed.expect("read"),
        [(InboxRowId(1), "in flight".to_string())]
    );
    assert!(live.try_recv().is_err(), "not delivered live as well");
    let sent = tokio::time::timeout(T, replying)
        .await
        .expect("in time")
        .expect("joined");
    assert!(sent.is_err(), "no window took it live");
}

/// u1's window reads its missed replies while a window on `reporter`
/// reports a reply sent before each read of the inbox is let through, more
/// times than a read starts again. What u1's window was listed, and how many
/// times the inbox was read.
async fn read_while_reported(reporter: SessionId) -> (Vec<(InboxRowId, String)>, usize) {
    let inbox = Arc::new(Missed {
        rows: Mutex::new(vec![(InboxRowId(1), "for u1".to_string(), false)]),
        read_held: Some(Semaphore::new(0)),
        ..Missed::default()
    });
    let hub = Hub::with_inbox(inbox.clone());
    let (other, _o) = hub.attach(&reporter);
    let (window, _live) = hub.attach(&u1());
    let mut reading = tokio::spawn(async move { window.missed_replies("acme").await });
    for n in 1..=super::READ_AGAIN + 1 {
        // Each read waits for its permit: report while it is held.
        tokio::time::timeout(T, async {
            while inbox.reads.load(Ordering::SeqCst) < n && !reading.is_finished() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a read started or the reading ended");
        if reading.is_finished() {
            break;
        }
        // A row the double does not hold: the report changes no row u1's
        // window could be listed, as a report on another session never does.
        other
            .replayed(InboxRowId(99), Sent::Delivered)
            .await
            .expect("reported");
        if let Some(held) = &inbox.read_held {
            held.add_permits(1);
        }
    }
    let listed = tokio::time::timeout(T, &mut reading)
        .await
        .expect("in time")
        .expect("joined")
        .expect("read");
    (listed, inbox.reads.load(Ordering::SeqCst))
}

/// S10: reports on another session during a read neither make u1's read
/// start again nor leave it empty: they cannot change u1's rows.
#[tokio::test]
async fn reports_on_another_session_do_not_make_a_read_start_again() {
    let (listed, reads) = read_while_reported(SessionId("acme/web/u2".into())).await;
    assert_eq!(listed, [(InboxRowId(1), "for u1".to_string())]);
    assert_eq!(reads, 1, "read once");
}

/// A report on the same session during each read still makes the read
/// start again, and after `READ_AGAIN` reads it lists none.
#[tokio::test]
async fn reports_on_the_same_session_make_a_read_start_again() {
    let (listed, reads) = read_while_reported(u1()).await;
    assert!(listed.is_empty(), "{listed:?}");
    assert_eq!(reads, super::READ_AGAIN);
}
