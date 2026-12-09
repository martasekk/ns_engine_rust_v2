//! `/v1/conversations`: a verified web customer lists, starts and closes
//! their conversations with one bot (conversations plan 3e, Q5).
//!
//! | request | answer |
//! |---|---|
//! | `GET /v1/conversations` | `200 {"conversations":[…]}`, the default one first |
//! | `POST /v1/conversations`, body `{"title"?: string}` | `201` the record; `409` at a cap; `400` a bad title |
//! | `POST /v1/conversations/{id}/close` | `204`; `404` unknown, closed or the default |
//!
//! Every route first asks who the caller is: no registry is `404`, no or a
//! refused token the flat `401`, anything but a verified web customer `403`,
//! and a bot with no queue `503` (a removed bot gets no new rows). Hellos
//! only attach to a conversation; these routes are the only writers of the
//! registry.
//!
//! Closing ends every window on the conversation and refuses whatever is
//! taken in for it later ([`nschannel_hub::Hub::release_session`]); what it
//! already stored still runs, answered into its log.

use std::net::SocketAddr;
use std::sync::Arc;

use nscore::{
    ConversationCaps, ConversationId, ConversationRecord, Conversations, Opened, SessionId,
    Timestamp,
};
use nsidentity::{Hello, Trust};

use crate::http::{Request, Response};
use crate::server::{Serve, CONVERSATIONS_PATH};

/// At most this many open conversations per customer per bot, the default
/// one not counted (Q4).
const OPEN_CAP: usize = 20;
/// At most this many conversations per customer per bot ever started,
/// closed ones included: a sanity bound only (Q4, S7).
const TOTAL_CAP: usize = 10_000;
/// The longest title, in characters (Q7).
const TITLE_MAX: usize = 100;

/// The session name these routes put in their hello. Only the shared-token
/// resolver reads it, and needs one to say the token is right; its identity
/// is then refused as not a verified web customer's (`403`), so the name is
/// never used for anything else.
const NO_SESSION: &str = "conversations";

/// The `{id}` of `POST /v1/conversations/{id}/close`, unchecked, or `None`
/// for any other path.
pub(crate) fn close_target(path: &str) -> Option<&str> {
    path.strip_prefix(CONVERSATIONS_PATH)?
        .strip_prefix('/')?
        .strip_suffix("/close")
}

/// `GET /v1/conversations`.
pub(crate) async fn list(serve: &Arc<Serve>, request: &Request, peer: SocketAddr) -> Response {
    let customer = match customer(serve, request, peer).await {
        Ok(customer) => customer,
        Err(refused) => return refused,
    };
    match customer.registry.list(&customer.owner).await {
        Ok(records) => Response::json(
            200,
            &serde_json::json!({
                "conversations": records.iter().map(record).collect::<Vec<_>>(),
            }),
        ),
        Err(e) => {
            eprintln!("http: {peer}: could not list conversations ({e})");
            Response::refused(500)
        }
    }
}

/// `POST /v1/conversations`.
pub(crate) async fn start(serve: &Arc<Serve>, request: &Request, peer: SocketAddr) -> Response {
    let customer = match customer(serve, request, peer).await {
        Ok(customer) => customer,
        Err(refused) => return refused,
    };
    let title = match start_title(&request.body) {
        Ok(title) => title,
        Err(bad) => {
            eprintln!("http: {peer}: refused a conversation ({bad})");
            return Response::json(400, &serde_json::json!({ "error": bad.to_string() }));
        }
    };
    let caps = ConversationCaps {
        open: OPEN_CAP,
        total: TOTAL_CAP,
    };
    let now = Timestamp(nscore::now_ms());
    match customer
        .registry
        .open(&customer.owner, title.as_deref(), now, caps)
        .await
    {
        Ok(Opened::New(started)) => Response::json(201, &record(&started)),
        Ok(Opened::TooManyOpen { cap }) => Response::json(
            409,
            &serde_json::json!({
                "error": format!("{cap} conversations are open already; close one first"),
                "cap": cap,
            }),
        ),
        Ok(Opened::TooMany { cap }) => Response::json(
            409,
            &serde_json::json!({
                "error": format!("{cap} conversations were started already"),
                "cap": cap,
            }),
        ),
        Err(e) => {
            eprintln!("http: {peer}: could not start a conversation ({e})");
            Response::refused(500)
        }
    }
}

/// `POST /v1/conversations/{id}/close`.
pub(crate) async fn close(serve: &Arc<Serve>, request: &Request, peer: SocketAddr) -> Response {
    let customer = match customer(serve, request, peer).await {
        Ok(customer) => customer,
        Err(refused) => return refused,
    };
    let unknown = || {
        Response::json(
            404,
            &serde_json::json!({ "error": crate::wire::NO_SUCH_CONVERSATION }),
        )
    };
    // The default conversation has no id, so it is never one to close.
    let Some(id) = close_target(request.path()).and_then(ConversationId::parse) else {
        return unknown();
    };
    let Some(session) = customer.owner.in_conversation(&id) else {
        return unknown();
    };
    let now = Timestamp(nscore::now_ms());
    match customer.registry.close(&customer.owner, &id, now).await {
        Ok(true) => {
            // After the registry, so a hello resolved before the close and
            // attaching after it finds the session released (hazard 5).
            let windows = serve.hub.release_session(&session);
            eprintln!(
                "http: {peer}: closed conversation {} ({windows} windows ended)",
                session.masked()
            );
            Response::text(204, "")
        }
        Ok(false) => unknown(),
        Err(e) => {
            eprintln!("http: {peer}: could not close a conversation ({e})");
            Response::refused(500)
        }
    }
}

/// Who may use these routes: a verified web customer, as the owner of their
/// conversations, and the registry they are kept in.
struct Customer {
    owner: SessionId,
    registry: Arc<dyn Conversations>,
}

/// The caller as a [`Customer`], or the response that refuses them.
async fn customer(
    serve: &Arc<Serve>,
    request: &Request,
    peer: SocketAddr,
) -> Result<Customer, Response> {
    let Some(registry) = serve.conversations.clone() else {
        return Err(Response::refused(404));
    };
    let Some(token) = crate::messages::bearer(request) else {
        return Err(Response::refused(401));
    };
    let hello = Hello {
        token,
        session: Some(NO_SESSION.into()),
        conversation: None,
    };
    let identity = match serve.resolver.resolve(hello).await {
        Ok(identity) => identity,
        Err(denied) => {
            eprintln!("http: {peer}: refused ({denied})");
            return Err(Response::refused(401));
        }
    };
    // Only a verified customer's default web session owns conversations; a
    // shared login's session is client-named and proves nothing (Q12).
    let owner = match identity.session.web_owner() {
        Some(owner) if identity.trust == Trust::Verified && owner == identity.session => owner,
        _ => {
            eprintln!(
                "http: {peer}: refused conversations to {} (not a verified web customer)",
                identity.session.masked()
            );
            return Err(Response::json(
                403,
                &serde_json::json!({
                    "error": "conversations are for a verified web customer's token",
                }),
            ));
        }
    };
    // A bot being removed whose resolver swap failed has no queue: it gets
    // no new rows.
    if serve.hub.sender_for(&identity.bot).is_none() {
        return Err(Response::refused(503));
    }
    Ok(Customer { owner, registry })
}

/// A conversation as the routes write it.
fn record(r: &ConversationRecord) -> serde_json::Value {
    serde_json::json!({
        "conversation": r.conversation.as_ref().map(ConversationId::as_str),
        "session": r.session.0,
        "title": r.title,
        "created": r.created.map(|t| t.0),
        "last_activity": r.last_activity.map(|t| t.0),
        "state": r.state.as_str(),
    })
}

/// The body of `POST /v1/conversations`. Empty is `{}`.
#[derive(serde::Deserialize)]
struct StartBody {
    #[serde(default)]
    title: Option<String>,
}

/// Why a start's body was refused.
#[derive(Debug, PartialEq, Eq)]
enum BadStart {
    /// The body is not `{"title"?: string}`.
    Body,
    /// The title is longer than [`TITLE_MAX`] characters, trimmed.
    TooLong(usize),
    /// The title holds a control character, a newline included.
    Control,
}

impl std::fmt::Display for BadStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BadStart::Body => write!(f, "the body is not {{\"title\"?: string}}"),
            BadStart::TooLong(n) => {
                write!(f, "the title has {n} characters, over {TITLE_MAX}")
            }
            BadStart::Control => write!(f, "the title holds a control character or a newline"),
        }
    }
}

/// The title a start's body gives, trimmed; `None` when it gives none or an
/// empty one.
fn start_title(body: &[u8]) -> Result<Option<String>, BadStart> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(None);
    }
    let body: StartBody = serde_json::from_slice(body).map_err(|_| BadStart::Body)?;
    let Some(title) = body.title else {
        return Ok(None);
    };
    // Checked before the trim, so a trailing newline is refused too.
    if title.chars().any(char::is_control) {
        return Err(BadStart::Control);
    }
    let title = title.trim();
    match title.chars().count() {
        0 => Ok(None),
        n if n > TITLE_MAX => Err(BadStart::TooLong(n)),
        _ => Ok(Some(title.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_trimmed_at_most_100_characters_and_free_of_control_characters() {
        let at_most = format!(r#"{{"title":"{}"}}"#, "é".repeat(TITLE_MAX));
        assert_eq!(
            start_title(at_most.as_bytes()),
            Ok(Some("é".repeat(TITLE_MAX)))
        );
        assert_eq!(
            start_title(br#"{"title":"  Order 1001  "}"#),
            Ok(Some("Order 1001".into()))
        );
        assert_eq!(start_title(b""), Ok(None));
        assert_eq!(start_title(b"{}"), Ok(None));
        assert_eq!(start_title(br#"{"title":"   "}"#), Ok(None));
        let over = format!(r#"{{"title":"{}"}}"#, "a".repeat(TITLE_MAX + 1));
        assert_eq!(
            start_title(over.as_bytes()),
            Err(BadStart::TooLong(TITLE_MAX + 1))
        );
        assert_eq!(
            start_title(br#"{"title":"tab\there"}"#),
            Err(BadStart::Control)
        );
        assert_eq!(start_title(br#"{"title":7}"#), Err(BadStart::Body));
    }

    #[test]
    fn only_a_close_path_names_a_conversation_to_close() {
        assert_eq!(close_target("/v1/conversations/c2/close"), Some("c2"));
        assert_eq!(close_target("/v1/conversations//close"), Some(""));
        assert_eq!(close_target("/v1/conversations/c2"), None);
        assert_eq!(close_target("/v1/conversations"), None);
        assert_eq!(close_target("/v1/messages/c2/close"), None);
    }
}
