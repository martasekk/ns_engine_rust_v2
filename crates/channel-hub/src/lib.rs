//! Where every way in meets the engines: one queue per company, one set of
//! windows per session, and nothing at all about credentials or sockets.
//!
//! A company's engine drains one [`TenantChannel`]. What fills it is not the
//! hub's business: a TCP socket (`ns-channel-tcp`), a browser's WebSocket or
//! a platform's signed webhook (`ns-channel-http`) all put messages in the
//! same queue and take replies out of the same map. That is the whole point
//! of this crate existing — the multi-tenant plan's D6 puts identity at the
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
//!    the reply's text and elements, and the company's words for the text
//!    fallback, for the ingress to put in whatever shape its own wire calls
//!    for.
//! 3. Per message: [`Hub::sender_for`] the company, then
//!    [`Hub::hand_over`]. A full queue waits, which is backpressure on that
//!    company's own callers and on nobody else's. `None` from `sender_for`
//!    means the hub is closed or that company has no queue: either way there
//!    is no engine to take the message.
//! 4. Around every other await: [`Hub::is_closed`] and [`Hub::notified`], in
//!    that order, so a shutdown is never missed by a task parked on a read.
//!
//! # What the binary does with it
//!
//! At startup, before any way in serves, [`Hub::open`] each configured company:
//! that creates the company's queue and hands back the one [`TenantChannel`]
//! its engine drains. A queue exists only because it was opened, so a message
//! for a company nobody opened has nowhere to go and is refused at the edge.
//!
//! # Map
//!
//! | module       | what it owns                                        |
//! |--------------|-----------------------------------------------------|
//! | [`hub`]      | the shared state, the ingress count and the shutdown |
//! | [`queues`]   | one inbound queue per company                        |
//! | [`outbound`] | which sinks hold a session, and delivery             |
//! | [`tenant`]   | one company's side of the hub                        |
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, removed crate by crate in Phase 1

mod hub;
mod outbound;
mod queues;
mod tenant;

pub use hub::{Hub, Ingress};
pub use outbound::{Outgoing, SinkHandle, OUTBOUND_DEPTH};
pub use queues::INBOUND_DEPTH;
pub use tenant::TenantChannel;
