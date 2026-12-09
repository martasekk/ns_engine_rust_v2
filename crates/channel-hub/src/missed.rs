//! Missed replies on attach (one-process plan 3f, D6, Q12 as changed by Q20).
//!
//! A reply no window took is marked in the inbox as not delivered
//! ([`BotChannel::send_reply`](crate::BotChannel)). When a window or a socket
//! attaches to that session later, its ingress asks its [`SinkHandle`] for
//! those replies, writes each to its own peer as a plain reply (text only;
//! "Said" lines are not kept), and reports each one written, which marks it
//! done. Three things make that exactly once, and they are why this lives in
//! the hub rather than in each ingress:
//!
//! - **A reply being marked while the window attaches.** A reply whose
//!   delivery found no window is marked not delivered a store write later.
//!   A window that attaches in between would read the inbox before the mark
//!   and miss it. So every reply that marks a row is counted while it is
//!   delivered and marked ([`Hub::replying`]), and the read waits until no
//!   reply on the session is in that gap. A reply that started after the
//!   attach found the window and is marked delivered, so it is never listed.
//! - **Two windows attaching at once.** A row listed to one window is
//!   claimed for its sink until that window reports it, so a second window
//!   reading at the same moment skips it. A claim goes with the sink.
//! - **A read racing a report.** A claim is let go when the row is reported
//!   done; a read that started before that report and claims after it would
//!   list a row already done. Each report counts on its session, and such
//!   a read of that session reads again.
//!
//! No lock is held across an await: the counts and claims are std maps
//! touched between awaits, and waiting is on a [`Notify`](tokio::sync::Notify).

use std::collections::HashMap;

use nscore::{InboxRowId, Sent, SessionId, StoreError, SESSION_PLATFORM};

use crate::hub::Hub;
use crate::outbound::SinkHandle;

/// How many times a read of missed replies starts again because a report
/// landed meanwhile, before it gives up and lists none: the replies stay
/// undelivered for the next window.
const READ_AGAIN: usize = 16;

/// Which sink each listed row is claimed for, and, per session being read,
/// how many reads are in flight and how many rows were reported done since
/// the first of them started.
#[derive(Default)]
pub(crate) struct Claims {
    by_row: HashMap<InboxRowId, u64>,
    reading: HashMap<SessionId, Reads>,
}

/// One session's reads of missed replies in flight, and the reports that
/// landed on it meanwhile. A report on another session cannot change this
/// session's rows, so it is not counted here. The entry goes when its last
/// read ends, so the map holds only sessions being read: a report with no
/// read in flight has no read to start again.
#[derive(Default)]
struct Reads {
    in_flight: usize,
    reported: u64,
}

/// One read of a session's missed replies, counted from its first read of
/// the inbox until it returns, is cancelled or fails.
struct Reading<'a> {
    hub: &'a Hub,
    session: &'a SessionId,
}

impl<'a> Reading<'a> {
    fn start(hub: &'a Hub, session: &'a SessionId) -> Self {
        hub.claims()
            .reading
            .entry(session.clone())
            .or_default()
            .in_flight += 1;
        Reading { hub, session }
    }
}

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        let mut claims = self.hub.claims();
        if let Some(reads) = claims.reading.get_mut(self.session) {
            reads.in_flight = reads.in_flight.saturating_sub(1);
            if reads.in_flight == 0 {
                claims.reading.remove(self.session);
            }
        }
    }
}

impl Claims {
    /// The reports on `session` while a read of it was in flight.
    fn reported(&self, session: &SessionId) -> u64 {
        self.reading.get(session).map_or(0, |r| r.reported)
    }
}

/// One reply on its way to a session's windows and into the inbox: counted
/// from before its delivery until its row is marked, so a window attaching
/// meanwhile waits for the mark before it reads what it missed. Dropped on
/// every path, a cancelled send included.
pub(crate) struct Replying<'a> {
    hub: &'a Hub,
    session: SessionId,
}

impl Drop for Replying<'_> {
    fn drop(&mut self) {
        let mut replying = self.hub.replying_map();
        if let Some(n) = replying.get_mut(&self.session) {
            *n = n.saturating_sub(1);
            if *n == 0 {
                replying.remove(&self.session);
            }
        }
        drop(replying);
        self.hub.replied_wake.notify_waiters();
    }
}

impl Hub {
    /// Counts one reply on `session` until the guard is dropped. Take it
    /// before the delivery, so a window that the delivery did not see is
    /// attached after the count (both maps are locked in that order).
    pub(crate) fn replying(&self, session: &SessionId) -> Replying<'_> {
        *self.replying_map().entry(session.clone()).or_default() += 1;
        Replying {
            hub: self,
            session: session.clone(),
        }
    }

    /// The replies in flight per session, recovered from a poison as the
    /// other maps are: every update through it is one count.
    pub(crate) fn replying_map(&self) -> std::sync::MutexGuard<'_, HashMap<SessionId, usize>> {
        self.replying.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The claims, recovered from a poison as the other maps are.
    pub(crate) fn claims(&self) -> std::sync::MutexGuard<'_, Claims> {
        self.claims.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Lets go of every row claimed for this sink: its window is gone, and
    /// what it did not report stays undelivered for the next one.
    pub(crate) fn release_claims(&self, sink: u64) {
        self.claims().by_row.retain(|_, owner| *owner != sink);
    }

    /// Waits until no reply on `session` is between its delivery and its
    /// mark, or the hub shuts down.
    async fn no_reply_in_flight(&self, session: &SessionId) {
        loop {
            let mut marked = Box::pin(self.replied_wake.notified());
            marked.as_mut().enable();
            if !self.replying_map().contains_key(session) {
                return;
            }
            let mut shutdown = Box::pin(self.notified());
            shutdown.as_mut().enable();
            if self.is_closed() {
                return;
            }
            tokio::select! {
                _ = &mut marked => {}
                _ = &mut shutdown => return,
            }
        }
    }
}

impl SinkHandle {
    /// The replies of this session that no window took, oldest first, each
    /// with its inbox row, for this window to write before anything else it
    /// is sent. Call it right after [`Hub::attach`](crate::Hub::attach)
    /// returned this handle and before the receiver is drained, then report
    /// each with [`replayed`](Self::replayed). Each is the reply's text:
    /// send it as a plain reply, without elements.
    ///
    /// Empty on a hub with no inbox, and for a session
    /// [released](crate::Hub::release_session): a closed conversation's
    /// missed replies are never replayed. A row listed here is not listed to
    /// another window until this one reports it not sent or goes.
    pub async fn missed_replies(&self, bot: &str) -> Result<Vec<(InboxRowId, String)>, StoreError> {
        let Some(inbox) = self.hub.inbox.clone() else {
            return Ok(Vec::new());
        };
        if self.hub.is_released(&self.session) {
            return Ok(Vec::new());
        }
        self.hub.no_reply_in_flight(&self.session).await;
        let _reading = Reading::start(&self.hub, &self.session);
        for _ in 0..READ_AGAIN {
            let before = self.hub.claims().reported(&self.session);
            let rows = inbox
                .undelivered(SESSION_PLATFORM, bot, &self.session.0)
                .await?;
            let mut claims = self.hub.claims();
            if claims.reported(&self.session) != before {
                // A row reported meanwhile may be in `rows` although it is
                // done now: read again.
                continue;
            }
            let mine: Vec<(InboxRowId, String)> = rows
                .into_iter()
                .filter(|(row, _)| claims.by_row.get(row).is_none_or(|o| *o == self.id))
                .collect();
            for (row, _) in &mine {
                claims.by_row.insert(*row, self.id);
            }
            return Ok(mine);
        }
        eprintln!(
            "hub: missed replies on session {} kept changing while read; they wait for the next \
             window",
            self.session.masked()
        );
        Ok(Vec::new())
    }

    /// Reports one row [`missed_replies`](Self::missed_replies) listed:
    /// `Delivered` when its reply was written to this window, which marks
    /// it done; `Abandoned` when the write failed, which leaves it
    /// undelivered for the next window. Either way this window's claim on
    /// it goes.
    pub async fn replayed(&self, row: InboxRowId, sent: Sent) -> Result<(), StoreError> {
        let settled = match (&self.hub.inbox, sent) {
            (Some(inbox), Sent::Delivered) => inbox.settle(row, Sent::Delivered).await,
            _ => Ok(()),
        };
        let mut claims = self.hub.claims();
        if sent == Sent::Delivered {
            if let Some(reads) = claims.reading.get_mut(&self.session) {
                reads.reported += 1;
            }
        }
        if claims.by_row.get(&row) == Some(&self.id) {
            claims.by_row.remove(&row);
        }
        settled
    }

    /// A retry of the message stored as `message_id` was answered with its
    /// saved reply: a reply nobody saw until now is settled delivered, as
    /// [`replayed`](Self::replayed) does, so no window replays it again. Any
    /// other row is left as it is. Nothing on a hub with no inbox.
    pub async fn retry_answered(&self, message_id: &str) -> Result<(), StoreError> {
        let Some(inbox) = self.hub.inbox.clone() else {
            return Ok(());
        };
        match inbox.unseen_row(SESSION_PLATFORM, message_id).await? {
            Some(row) => self.replayed(row, Sent::Delivered).await,
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
