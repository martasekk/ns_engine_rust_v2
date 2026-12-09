//! The JSON shapes a client sends and reads.
//!
//! Deliberately the same objects `ns-channel-tcp` puts on its lines, so a
//! client library written for one transport works on the other by changing
//! how it connects and nothing else.

use std::collections::BTreeMap;

use nscore::chat::{Answer, Choice, Element, ElementId, Given, Input, Shape};
use nscore::{Incoming, SessionId};

/// A message from a client: its text, and, when it answers an element the
/// reply under it carried, which one and what was given (chat-elements
/// plan). The text is always the readable form: the label pressed, or the
/// form's "Label: value" lines.
#[derive(serde::Deserialize)]
pub(crate) struct Text {
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) answer: Option<WireAnswer>,
}

/// An answer as a client sends it: `{"element", "choice"}` for a press, or
/// `{"element", "values"}` for a form. Anything else is a malformed frame.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WireAnswer {
    element: String,
    #[serde(default)]
    choice: Option<String>,
    #[serde(default)]
    values: Option<BTreeMap<String, String>>,
}

impl WireAnswer {
    /// The answer, or `None` when it names both a choice and values, or
    /// neither: such a frame is ignored like any other malformed one.
    pub(crate) fn into_answer(self) -> Option<Answer> {
        let given = match (self.choice, self.values) {
            (Some(choice), None) => Given::Choice(choice),
            (None, Some(values)) => Given::Form(values),
            _ => return None,
        };
        Some(Answer {
            element: ElementId(self.element),
            given,
        })
    }
}

/// What a client sent, as the engine takes it, or `None` for a frame whose
/// answer is malformed.
pub(crate) fn incoming(
    session: SessionId,
    text: String,
    answer: Option<WireAnswer>,
) -> Option<Incoming> {
    let answer = match answer {
        Some(a) => Some(a.into_answer()?),
        None => None,
    };
    Some(Incoming {
        answer,
        ..Incoming::text(session, text)
    })
}

/// A reply, out: its text, and the elements under it, left out when there
/// are none so a reply without them is the line it always was.
#[derive(serde::Serialize)]
pub(crate) struct Reply<'a> {
    session: &'a str,
    text: &'a str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    elements: Vec<WireElement<'a>>,
}

impl<'a> Reply<'a> {
    pub(crate) fn new(session: &'a str, reply: &'a nscore::chat::Reply) -> Self {
        Self {
            session,
            text: &reply.text,
            elements: reply.elements.iter().map(WireElement::from).collect(),
        }
    }

    /// The reply as one JSON line, or `None` (logged) in the case serde
    /// cannot write it, which strings and maps of strings never are.
    pub(crate) fn line(&self) -> Option<String> {
        serde_json::to_string(self)
            .map_err(|e| eprintln!("wire: a reply did not serialize ({e}); it is in the log only"))
            .ok()
    }
}

/// A message refused before it was taken in, out on a window or a socket:
/// `{"session", "code", "error"}`, with the status a request would have
/// been answered with as its `code` (429 when the bot is busy with this
/// session or its customer, 500 when the message could not be stored).
/// It has no `text`, so a client never draws it as a reply; the message it
/// refuses was not stored and will not be answered.
#[derive(serde::Serialize)]
pub(crate) struct Refusal<'a> {
    session: &'a str,
    code: u16,
    error: &'a str,
}

/// What a window, a socket and a request are told when the session already
/// has as many unanswered messages as the inbox keeps for it.
pub(crate) const BUSY: &str =
    "the bot is busy with this session's earlier messages; wait for a reply, then send it again";
/// What a window, a socket and a request are told when the session's web
/// customer already has as many unanswered messages, over all their
/// conversations with the bot, as the inbox keeps for one customer.
pub(crate) const CUSTOMER_BUSY: &str =
    "the bot is busy with this customer's earlier messages across their conversations; wait for a reply, then send it again";
/// What a window and a socket are told when the inbox could not store the
/// message.
pub(crate) const NOT_STORED: &str = "the message could not be stored; send it again";
/// What a request is told, with `404`, when its token was verified and the
/// conversation it names is not an open one of that customer with that bot
/// (conversations plan, Q6). A window is told the same by close 4004.
pub(crate) const NO_SUCH_CONVERSATION: &str = "no such conversation";
/// What a request is told, with `409` and its stored `message_id`, when its
/// conversation was closed while it waited for the reply (Q19).
pub(crate) const CLOSED_WHILE_WAITING: &str =
    "the conversation was closed; the message is stored and answered into its log";

impl<'a> Refusal<'a> {
    /// The bot is busy with this session: [`BUSY`], as `429`.
    pub(crate) fn busy(session: &'a str) -> Self {
        Self {
            session,
            code: 429,
            error: BUSY,
        }
    }

    /// The bot is busy with this session's customer: [`CUSTOMER_BUSY`], as
    /// `429`.
    pub(crate) fn customer_busy(session: &'a str) -> Self {
        Self {
            session,
            code: 429,
            error: CUSTOMER_BUSY,
        }
    }

    /// The inbox failed: [`NOT_STORED`], as `500`.
    pub(crate) fn not_stored(session: &'a str) -> Self {
        Self {
            session,
            code: 500,
            error: NOT_STORED,
        }
    }

    /// The refusal as one JSON line, or `None` (logged) in the case serde
    /// cannot write it, which strings and numbers never are.
    pub(crate) fn line(&self) -> Option<String> {
        serde_json::to_string(self)
            .map_err(|e| eprintln!("wire: a refusal did not serialize ({e})"))
            .ok()
    }
}

/// An element as a client draws it. What it is *for* never goes out.
#[derive(serde::Serialize)]
struct WireElement<'a> {
    id: &'a str,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<&'a [Choice]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fields: Option<Vec<WireField<'a>>>,
}

/// A form field: `name` is the detail it fills, `input` one of `text`,
/// `email`, `date`, `number` and `choice`, the last with its `options`.
#[derive(serde::Serialize)]
struct WireField<'a> {
    name: &'a str,
    label: &'a str,
    input: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    options: Option<&'a [Choice]>,
}

impl<'a> From<&'a Element> for WireElement<'a> {
    fn from(element: &'a Element) -> Self {
        let id = element.id.0.as_str();
        match &element.shape {
            Shape::Choices { options } => Self {
                id,
                kind: "choices",
                options: Some(options),
                fields: None,
            },
            Shape::Form { fields } => Self {
                id,
                kind: "form",
                options: None,
                fields: Some(
                    fields
                        .iter()
                        .map(|f| {
                            let (input, options) = match &f.input {
                                Input::Text => ("text", None),
                                Input::Email => ("email", None),
                                Input::Date => ("date", None),
                                Input::Number => ("number", None),
                                Input::Choice { options } => ("choice", Some(options.as_slice())),
                            };
                            WireField {
                                name: &f.role,
                                label: &f.label,
                                input,
                                options,
                            }
                        })
                        .collect(),
                ),
            },
        }
    }
}

/// The body of a `POST /v1/messages`.
///
/// `session` is honoured only under the shared token, which proves nothing
/// and is loopback-only anyway; a verified credential derives the session
/// and this field is ignored. It is the same field, with the same rule, as
/// the hello's.
#[derive(serde::Deserialize)]
pub(crate) struct PostMessage {
    pub(crate) text: String,
    #[serde(default)]
    pub(crate) answer: Option<WireAnswer>,
    #[serde(default)]
    pub(crate) session: Option<String>,
    /// The client's own id for this message (Q11). A request sent again
    /// with the same id is stored once and answered with the one reply
    /// (Q19). Without it, each request is a new message.
    #[serde(default)]
    pub(crate) message_id: Option<String>,
    /// One of the verified customer's conversations (`c3`), with the same
    /// rule as the hello's: absent or empty is the default conversation.
    #[serde(default)]
    pub(crate) conversation: Option<String>,
}
