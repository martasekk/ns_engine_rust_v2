//! Where every way in meets the engines: one queue per bot, one set of
//! windows per session, and nothing at all about credentials or sockets.
//!
//! A bot's engine drains one [`BotChannel`]. What fills it is not the
//! hub's business: a TCP socket (`ns-channel-tcp`), a browser's WebSocket or
//! a platform's signed webhook (`ns-channel-http`) all put messages in the
//! same queue and take replies out of the same map. That is the whole point
//! of this crate existing — the runtime plan's D6 puts identity at the
//! edge, one resolver per arrival, and everything downstream reads only what
//! the resolver produced. The layer downstream of *every* edge is this one,
//! so it holds no resolver, no address and no wire format.
//!
//! # What an ingress does with it
//!
//! 1. [`Hub::ingress`] once, and hold the handle: the last one dropped is
//!    the shutdown, so a process with a socket and a webhook endpoint stays
//!    up until both are gone.
//! 2. Per arrival: resolve an identity its own way, then
//!    [`Hub::attach`] a sink for that session and drain the receiver it
//!    hands back — that is where replies come out, each an [`Outgoing`]:
//!    the reply's text and elements, and the bot's words for the text
//!    fallback, for the ingress to put in whatever shape its own wire calls
//!    for. On a hub with an inbox, before draining it, write the replies
//!    nobody saw ([`SinkHandle::missed_replies`]) and report each
//!    ([`SinkHandle::replayed`]).
//! 3. Per message: [`Hub::sender_for`] the bot, then
//!    [`Hub::hand_over`]. A full queue waits, which is backpressure on that
//!    bot's own callers and on nobody else's. `None` from `sender_for`
//!    means the hub is closed or that bot has no queue: either way there
//!    is no engine to take the message. Or, in one call, [`Hub::take_in`]:
//!    on a hub built [with an inbox](Hub::with_inbox) it stores the message
//!    first and that bot's session pump hands it over; without one it does
//!    the two calls above.
//! 4. Around every other await: [`Hub::is_closed`] and [`Hub::notified`], in
//!    that order, so a shutdown is never missed by a task parked on a read.
//!
//! # What the binary does with it
//!
//! At startup, before any way in serves, [`Hub::open`] each configured bot:
//! that creates the bot's queue and hands back the one [`BotChannel`]
//! its engine drains. A queue exists only because it was opened, so a message
//! for a bot nobody opened has nowhere to go and is refused at the edge.
//!
//! # Map
//!
//! | module       | what it owns                                        |
//! |--------------|-----------------------------------------------------|
//! | [`hub`]      | the shared state, the ingress count and the shutdown |
//! | [`queues`]   | one inbound queue per bot                            |
//! | [`outbound`] | which sinks hold a session, and delivery             |
//! | [`bot`]      | one bot's side of the hub                            |
//! | [`inbox`]    | session messages stored, then pumped to the queues   |
//! | [`missed`]   | replies nobody saw, given to the next window         |
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, removed crate by crate in Phase 1

mod bot;
mod hub;
mod inbox;
mod missed;
mod outbound;
mod queues;

pub use bot::BotChannel;
pub use hub::{Hub, Ingress};
pub use inbox::{TakeInError, TakenIn};
pub use outbound::{Outgoing, SinkHandle, OUTBOUND_DEPTH};
pub use queues::INBOUND_DEPTH;
