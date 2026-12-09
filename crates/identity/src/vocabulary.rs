//! The words the rest of the crate is spoken in.
//!
//! An identity, how much of it is believed, the claims it was read out of, and
//! the two traits a channel holds. Nothing here knows how a signature is
//! checked or what a token looks like.

use nscore::SessionId;
use serde::{Deserialize, Serialize};

/// Who a connection speaks for, once what it presented has been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The bot the session belongs to. Also the first segment of the
    /// session id, so two bots cannot collide in one flat namespace.
    pub bot: String,
    pub session: SessionId,
    pub trust: Trust,
}

/// How much the harness may believe about an identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    /// Nobody proved anything: loopback development, or a shared token.
    Anonymous,
    /// A credential signed by the company's key checked out.
    Verified,
}

/// The JWT claims this harness reads. `bot` names the bot the token reaches.
///
/// No `iss`: one key set per process already proves who issued the token.
/// Unknown fields are not denied, so a token that also carries `iss` parses
/// and the `iss` is ignored; one without `bot` does not parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Claims {
    pub bot: String,
    pub sub: String,
    /// Issued at, unix seconds.
    pub iat: u64,
    /// Expires at, unix seconds.
    pub exp: u64,
}

/// Why a credential was refused.
///
/// These variants exist to say precisely what went wrong *in a log line*. A
/// caller must never echo one to a client, nor render one into a wire error:
/// telling an attacker whether the bot is unknown, the signature wrong or
/// the token merely stale hands them an oracle. Log the `Denied` and send back
/// one flat refusal.
///
/// The one exception is [`Denied::UnknownConversation`], which a caller tells
/// apart (`404`, close 4004). It comes only after the token was verified, so
/// it tells nothing to somebody without a genuine token, and the token's
/// holder learns only that one of their own conversations is not open.
#[derive(Debug, thiserror::Error)]
pub enum Denied {
    #[error("malformed token: {0}")]
    Malformed(&'static str),
    #[error("unsupported algorithm {alg:?}: only HS256 is accepted")]
    UnsupportedAlgorithm { alg: String },
    #[error("token names bot {bot:?}, which is not served here")]
    UnknownBot { bot: String },
    #[error("signature matches no active signing key (token names bot {bot:?})")]
    BadSignature { bot: String },
    #[error("expired at {exp}, now {now} (unix seconds)")]
    Expired { exp: u64, now: u64 },
    #[error("issued at {iat}, before the revocation floor {floor} (unix seconds)")]
    IssuedBeforeFloor { iat: u64, floor: u64 },
    #[error("issued at {iat}, ahead of now {now} by more than {skew}s (unix seconds)")]
    IssuedInTheFuture { iat: u64, now: u64, skew: u64 },
    #[error("claims a life of {lifetime}s, more than the {max}s a token may hold")]
    LifetimeTooLong { lifetime: u64, max: u64 },
    #[error("presented token does not match the shared token of bot {bot:?}")]
    WrongSharedToken { bot: String },
    /// The hello names a conversation where there are none to reach: the
    /// resolver keeps no conversation registry, the identity is not a
    /// verified web customer's, or the registry could not be read. Refused
    /// rather than given the default conversation, so a client never talks in
    /// a conversation it did not name.
    #[error("no conversations here: {why}")]
    NoConversations { why: String },
    /// The token was verified, and the conversation it names is not an open
    /// one of that customer with that bot: unknown, closed or malformed. The
    /// one variant a caller tells apart (see the type's doc).
    #[error("no open conversation {conversation:?} of {}", .owner.masked())]
    UnknownConversation {
        owner: SessionId,
        conversation: String,
    },
}

/// Turns one channel's arrival into an identity.
///
/// `A` is that channel's own arrival type ([`Hello`] for the TCP hello, a
/// signed request for a webhook). The future is boxed by `async_trait` because
/// channels hold a `dyn IdentityResolver<A>`.
#[async_trait::async_trait]
pub trait IdentityResolver<A: Send + 'static>: Send + Sync {
    async fn resolve(&self, arrival: A) -> Result<Identity, Denied>;
    /// True when this resolver proves nothing and the listener must therefore
    /// refuse to serve anything but loopback.
    fn loopback_only(&self) -> bool {
        false
    }
    /// For the startup banner and the refusal log line.
    fn describe(&self) -> &str;
}

/// Checks a bearer token a client presents. The seam between "is this token
/// genuine" and "what identity does it stand for", so that a later resolver
/// over a different arrival can reuse the token check unchanged.
pub trait TokenVerifier: Send + Sync {
    fn verify(&self, token: &str) -> Result<Claims, Denied>;
}

/// What a TCP client sends first.
///
/// `session` is honoured only by [`SharedTokenResolver`](crate::SharedTokenResolver),
/// which proves nothing anyway and is loopback-only. A verified resolver
/// derives the session from the token and ignores this field, so a client
/// cannot name itself into somebody else's conversation. The field stays on
/// the wire so that the format, and every existing test of it, is unchanged.
///
/// `conversation` names one of a verified web customer's conversations
/// (`c3`); only [`ConversationResolver`](crate::ConversationResolver) honours
/// it, every other resolver refuses a hello that names one. Absent or empty is
/// the customer's default conversation, as before conversations existed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub token: String,
    #[serde(default)]
    pub session: Option<String>,
    /// The conversation to attach to; `None` or `""` is the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
}

impl Hello {
    /// The conversation this hello names, `None` when the field is absent or
    /// empty.
    pub(crate) fn named_conversation(&self) -> Option<&str> {
        self.conversation.as_deref().filter(|c| !c.is_empty())
    }
}

/// A verified session id, shaped by [`SessionId::web`] in `ns-core`.
///
/// `/` is the namespace separator, which is exactly why [`valid_claim`] refuses
/// a claim containing one: a `sub` of `"b/web/c"` would otherwise let a token
/// for bot `a` name the session of any subject it liked.
pub fn session_id(bot: &str, sub: &str) -> SessionId {
    SessionId::web(bot, sub)
}

/// `[A-Za-z0-9_.:-]{1,64}`, the charset a claim may use to become part of a
/// session id.
pub fn valid_claim(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}
