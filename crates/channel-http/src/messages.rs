//! `POST /v1/messages`: one message, one reply, nothing held open.
//!
//! The shape for a caller that cannot or does not want to hold a socket: a
//! script, a cron job, a desktop app that would rather make a request than
//! keep a connection, a back end integrating this engine behind its own UI.
//! `curl` with a bearer token is a complete client.
//!
//! It is the same conversation as the chat window's, not a second kind of
//! one: the credential resolves to the same session id, the message joins
//! the same company queue, and the reply comes out of the same hub. A caller
//! that posts here while a browser tab is open on the same session gets the
//! reply *and so does the tab*.
//!
//! What it cannot do is wait for ever. A turn takes seconds and this holds a
//! request open while it runs, so `reply_timeout` bounds it and a caller
//! that hits the bound is told 504 — the turn is still running, and its
//! answer is in the log and on any window that holds the session. On a hub
//! with an inbox the message was stored first, so a 504 means it is stored
//! and will be answered.
//!
//! A request may name its message with `message_id` (Q11). Sent again with
//! the same id (a retry after a lost response), it is stored once and the
//! turn runs once (Q19): while the turn waits or runs, the retry waits with
//! the first request and gets the same reply; once the turn has ended, the
//! retry gets the saved reply's text at once. A `message_id` that is empty,
//! over 128 bytes or holds a control character is a bad request (400).
//!
//! A request may name one of its verified customer's conversations with
//! `conversation` (`c3`), as a hello may; absent or empty is the default
//! one. A conversation that is not an open one of that customer is a `404`,
//! told only once the token was verified. A retried `message_id` is a retry
//! only within its own conversation.
//!
//! A conversation closed before its message was taken in is a `404`, as an
//! unknown one. One closed after its message was stored ends the wait with
//! `409` and the stored `message_id`: the message is answered into the
//! conversation's log, so it must not be sent again (Q19).

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use nschannel_hub::{Outgoing, SinkHandle, TakeInError, TakenIn};
use nscore::{Incoming, Outcome, SessionId, Via};
use nsidentity::{Denied, Hello};
use tokio::sync::mpsc;

use crate::http::{Request, Response};
use crate::server::Serve;
use crate::wire::PostMessage;

pub(crate) async fn one_message(
    serve: &Arc<Serve>,
    request: &Request,
    peer: SocketAddr,
) -> Response {
    let Some(token) = bearer(request) else {
        return Response::refused(401);
    };
    let Ok(body) = serde_json::from_slice::<PostMessage>(&request.body) else {
        return Response::refused(400);
    };
    if body.text.trim().is_empty() {
        return Response::refused(400);
    }
    // The same hello the socket and the WebSocket send, assembled out of a
    // header and a body rather than read off a line. One resolver, one rule
    // about who may name a session.
    let hello = Hello {
        token,
        session: body.session,
        conversation: body.conversation,
    };
    let (bot, session) = match serve.resolver.resolve(hello).await {
        Ok(identity) => (identity.bot, identity.session),
        // Told apart, and only after the token was verified (conversations
        // plan, Q6): the client named a conversation of its own that is not
        // open.
        Err(denied @ Denied::UnknownConversation { .. }) => {
            eprintln!("http: {peer}: refused ({denied})");
            return Response::json(
                404,
                &serde_json::json!({ "error": crate::wire::NO_SUCH_CONVERSATION }),
            );
        }
        Err(denied) => {
            eprintln!("http: {peer}: refused ({denied})");
            return Response::refused(401);
        }
    };

    // An answer that names neither or both of a choice and values is a
    // malformed body, as on the socket.
    let Some(incoming) = crate::wire::incoming(session.clone(), body.text, body.answer) else {
        return Response::refused(400);
    };
    // Attached *before* the message is taken in: a turn that answers
    // quickly must not answer into a session nobody is holding yet, and a
    // retry must be holding the session before it reads that the turn is
    // still running.
    let (held, replies) = serve.hub.attach(&session);
    let client_id = match body.message_id.map(checked_client_id).transpose() {
        Ok(id) => id,
        Err(bad) => {
            eprintln!("http: {peer}: refused a message_id ({bad})");
            return Response::refused(400);
        }
    };
    // Kept only to ask again what became of a retried message.
    let again = client_id.as_ref().map(|id| (incoming.clone(), id.clone()));
    let taken = serve
        .hub
        .take_in(&bot, Via::Http, incoming, client_id.as_deref())
        .await;
    // The id the message is stored under, for a `409` should its
    // conversation be closed while this waits.
    let mut stored_as = None;
    let recheck = match taken {
        Ok(TakenIn::HandedOver) => None,
        Ok(TakenIn::Stored { message_id }) => {
            stored_as = Some(message_id);
            None
        }
        Ok(TakenIn::Retry {
            outcome,
            message_id,
        }) => match outcome {
            Outcome::Answered { text } => {
                retry_answered(&held, &message_id, peer).await;
                return saved(&session, &text, peer);
            }
            Outcome::GaveUp(why) => return given_up(&session, why, peer),
            // Waits with the first request, for the one reply.
            Outcome::Waiting | Outcome::Running => {
                stored_as = Some(message_id);
                again.map(|(incoming, id)| Recheck {
                    bot: &bot,
                    incoming,
                    client_id: id,
                })
            }
        },
        // The shard is shutting down, or this company has no queue (the
        // resolver only yields companies opened at startup, so in production
        // it is the shutdown). Retryable, and said so.
        Err(TakeInError::NoQueue) => return Response::refused(503),
        Err(TakeInError::Busy) => {
            eprintln!(
                "http: {peer}: refused a message on session {} (busy)",
                session.masked()
            );
            return Response::json(
                429,
                &serde_json::json!({ "session": session.0, "error": crate::wire::BUSY }),
            );
        }
        Err(TakeInError::CustomerBusy) => {
            eprintln!(
                "http: {peer}: refused a message on session {} (customer busy)",
                session.masked()
            );
            return Response::json(
                429,
                &serde_json::json!({
                    "session": session.0,
                    "error": crate::wire::CUSTOMER_BUSY,
                }),
            );
        }
        // Its conversation was closed after the hello resolved: told as an
        // unknown one, and nothing was stored.
        Err(TakeInError::Released) => {
            eprintln!(
                "http: {peer}: refused a message on session {} (closed)",
                session.masked()
            );
            return Response::json(
                404,
                &serde_json::json!({ "error": crate::wire::NO_SUCH_CONVERSATION }),
            );
        }
        Err(TakeInError::Store(e)) => {
            eprintln!("http: {peer}: could not take a message in ({e})");
            return Response::refused(500);
        }
    };

    match wait_for_reply(serve, replies, recheck).await {
        Waited::Reply(out) => reply(&session, &out.reply, peer),
        Waited::Saved(text) => {
            if let Some(message_id) = &stored_as {
                retry_answered(&held, message_id, peer).await;
            }
            saved(&session, &text, peer)
        }
        Waited::GaveUp(why) => given_up(&session, why, peer),
        // The sink was released without a reply: the conversation was
        // closed after the message was stored (conversations plan 3e, Q19).
        // It is answered into the log, so it must not be sent again.
        Waited::Closed => match stored_as {
            Some(message_id) => {
                eprintln!(
                    "http: {peer}: session {} was closed while its message waited",
                    session.masked()
                );
                Response::json(
                    409,
                    &serde_json::json!({
                        "message_id": message_id,
                        "error": crate::wire::CLOSED_WHILE_WAITING,
                    }),
                )
            }
            // Nothing was stored: retryable, as the hub going down is.
            None => Response::refused(503),
        },
        Waited::TimedOut => {
            eprintln!(
                "http: {peer}: session {} did not answer within {:?}; the turn is still running",
                session.0, serve.cfg.reply_timeout
            );
            Response::json(
                504,
                &serde_json::json!({
                    "session": session.0,
                    "error": "the turn is still running; hold a chat window for the reply",
                }),
            )
        }
    }
}

/// The longest `message_id` a request may send, in bytes.
const CLIENT_ID_MAX: usize = 128;

/// Why a request's `message_id` was refused.
#[derive(Debug, PartialEq, Eq)]
enum BadClientId {
    /// It was empty.
    Empty,
    /// It was longer than [`CLIENT_ID_MAX`] bytes.
    TooLong(usize),
    /// It held a control character.
    Control,
}

impl std::fmt::Display for BadClientId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BadClientId::Empty => write!(f, "it is empty"),
            BadClientId::TooLong(n) => write!(f, "{n} bytes, over {CLIENT_ID_MAX}"),
            BadClientId::Control => write!(f, "it holds a control character"),
        }
    }
}

/// A request's `message_id`, if it may name a message: not empty, at most
/// [`CLIENT_ID_MAX`] bytes, and no control characters.
fn checked_client_id(id: String) -> Result<String, BadClientId> {
    if id.is_empty() {
        Err(BadClientId::Empty)
    } else if id.len() > CLIENT_ID_MAX {
        Err(BadClientId::TooLong(id.len()))
    } else if id.chars().any(char::is_control) {
        Err(BadClientId::Control)
    } else {
        Ok(id)
    }
}

/// How often a retry that waits with the first request asks again what
/// became of the message. A reply that went out after the first request
/// attached but before the retry did, with its row not marked yet, reaches
/// the retry no other way.
const RECHECK_EVERY: Duration = Duration::from_millis(500);

/// What a retry needs to ask again what became of its message: taking the
/// same client id in again stores nothing and answers from the inbox.
struct Recheck<'a> {
    bot: &'a str,
    incoming: Incoming,
    client_id: String,
}

/// How the wait for a reply ended.
enum Waited {
    /// A reply reached this request's sink.
    Reply(Arc<Outgoing>),
    /// A retry learned its turn had ended, with this saved reply.
    Saved(String),
    /// A retry learned its message was given up.
    GaveUp(nscore::GaveUp),
    /// The sink was released.
    Closed,
    /// Nothing within `reply_timeout`.
    TimedOut,
}

/// Waits up to `reply_timeout` for the next reply on the session; a retry
/// also asks every [`RECHECK_EVERY`] whether its turn has ended.
async fn wait_for_reply(
    serve: &Serve,
    mut replies: mpsc::Receiver<Arc<Outgoing>>,
    recheck: Option<Recheck<'_>>,
) -> Waited {
    let deadline = tokio::time::Instant::now() + serve.cfg.reply_timeout;
    let Some(recheck) = recheck else {
        return match tokio::time::timeout_at(deadline, replies.recv()).await {
            Ok(Some(out)) => Waited::Reply(out),
            Ok(None) => Waited::Closed,
            Err(_) => Waited::TimedOut,
        };
    };
    loop {
        let next = (tokio::time::Instant::now() + RECHECK_EVERY).min(deadline);
        match tokio::time::timeout_at(next, replies.recv()).await {
            Ok(Some(out)) => return Waited::Reply(out),
            Ok(None) => return Waited::Closed,
            Err(_) if next >= deadline => return Waited::TimedOut,
            Err(_) => {}
        }
        let asked = serve
            .hub
            .take_in(
                recheck.bot,
                Via::Http,
                recheck.incoming.clone(),
                Some(&recheck.client_id),
            )
            .await;
        match asked {
            Ok(TakenIn::Retry {
                outcome: Outcome::Answered { text },
                ..
            }) => return Waited::Saved(text),
            Ok(TakenIn::Retry {
                outcome: Outcome::GaveUp(why),
                ..
            }) => return Waited::GaveUp(why),
            // Still waiting or running, or nothing to learn this time (the
            // bot's queue closed for a rebuild, the inbox failed): keep
            // waiting for the reply.
            _ => {}
        }
    }
}

/// A reply as the response's body, `200`.
fn reply(session: &SessionId, reply: &nscore::chat::Reply, peer: SocketAddr) -> Response {
    match serde_json::to_value(crate::wire::Reply::new(&session.0, reply)) {
        Ok(body) => Response::json(200, &body),
        // Strings and maps of strings always serialize; said anyway rather than assumed.
        Err(e) => {
            eprintln!("http: {peer}: a reply did not serialize ({e})");
            Response::refused(500)
        }
    }
}

/// A retry whose turn has ended: the saved reply's text, `200`. Text only,
/// because the log's `Replied` holds no elements.
fn saved(session: &SessionId, text: &str, peer: SocketAddr) -> Response {
    reply(session, &nscore::chat::Reply::text(text.to_string()), peer)
}

/// A retry is about to be answered with its saved reply: a reply nobody saw
/// is settled delivered, so the next window on the session does not get it
/// again (S8). A settle that fails (a window settled it first, the inbox
/// failed) is logged, and the retry is answered anyway.
async fn retry_answered(held: &SinkHandle, message_id: &str, peer: SocketAddr) {
    if let Err(e) = held.retry_answered(message_id).await {
        eprintln!("http: {peer}: a retry's saved reply was not marked delivered ({e})");
    }
}

/// A retry whose message was given up with no reply on record: `409`, with
/// why, so the client sends it again under a new id if it still means it.
fn given_up(session: &SessionId, why: nscore::GaveUp, peer: SocketAddr) -> Response {
    eprintln!(
        "http: {peer}: a retry of a message given up ({}) on session {}",
        why.as_str(),
        session.masked()
    );
    Response::json(
        409,
        &serde_json::json!({
            "session": session.0,
            "error": format!(
                "this message was not answered ({}); send it again with a new message_id",
                why.as_str()
            ),
        }),
    )
}

/// The bearer token, or nothing. The scheme is matched case-insensitively
/// because clients disagree about its capitalisation and none of them is
/// wrong.
pub(crate) fn bearer(request: &Request) -> Option<String> {
    let value = request.header("authorization")?;
    let (scheme, token) = value.split_once(' ')?;
    scheme
        .eq_ignore_ascii_case("bearer")
        .then(|| token.trim().to_string())
        .filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_auth(value: &str) -> Request {
        Request {
            method: "POST".into(),
            target: "/v1/messages".into(),
            headers: vec![("Authorization".into(), value.into())],
            body: Vec::new(),
            keep_alive: false,
        }
    }

    #[test]
    fn a_client_id_is_refused_empty_over_128_bytes_or_with_a_control_character() {
        let at_most = "a".repeat(CLIENT_ID_MAX);
        assert_eq!(checked_client_id(at_most.clone()), Ok(at_most));
        assert_eq!(checked_client_id("z:c:w".into()), Ok("z:c:w".into()));
        assert_eq!(checked_client_id(String::new()), Err(BadClientId::Empty));
        assert_eq!(
            checked_client_id("a".repeat(CLIENT_ID_MAX + 1)),
            Err(BadClientId::TooLong(CLIENT_ID_MAX + 1))
        );
        assert_eq!(checked_client_id("r\n1".into()), Err(BadClientId::Control));
    }

    #[test]
    fn the_bearer_scheme_is_read_whatever_its_capitalisation() {
        assert_eq!(bearer(&with_auth("Bearer abc")).as_deref(), Some("abc"));
        assert_eq!(bearer(&with_auth("bearer abc")).as_deref(), Some("abc"));
        assert_eq!(bearer(&with_auth("BEARER abc")).as_deref(), Some("abc"));
        // Anything else is not a credential this route knows.
        assert_eq!(bearer(&with_auth("Basic abc")), None);
        assert_eq!(bearer(&with_auth("Bearer ")), None);
        assert_eq!(bearer(&with_auth("abc")), None);
    }
}
