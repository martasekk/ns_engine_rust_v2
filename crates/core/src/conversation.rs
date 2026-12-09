//! A verified web customer's conversations with one bot (conversations plan,
//! 3a-3c).
//!
//! The customer is `(bot, sub)` from their token. Their default conversation
//! is the session `{bot}/web/{sub}`, as before conversations existed; each
//! further one is `{bot}/web/{sub}/{conversation}`, with a conversation id the
//! server minted. The default session id is the customer's *owner* key: it
//! holds the bot, so everything keyed by it is per bot by construction.

use crate::event::{SessionId, Timestamp};

/// A conversation's id within one customer's list: `c1`, `c2`, … Minted by
/// the store, never reused. Only `c[1-9][0-9]{0,18}` is one, so a session id
/// built from it can never gain a fifth segment.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConversationId(String);

impl ConversationId {
    /// The id `text` names, or `None` unless it is `c` and 1 to 19 digits
    /// with no leading zero.
    pub fn parse(text: &str) -> Option<Self> {
        let digits = text.strip_prefix('c')?;
        let shaped = (1..=19).contains(&digits.len())
            && digits.bytes().all(|b| b.is_ascii_digit())
            && !digits.starts_with('0');
        shaped.then(|| ConversationId(text.to_owned()))
    }

    /// The id as written: `c3`.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for ConversationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Whether a conversation can still be reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConversationState {
    /// A hello may attach to it and messages may be taken in.
    Open,
    /// Closed by its customer: its log, facts and registry row stay, and no
    /// hello reaches it again. The default conversation is never closed.
    Closed,
}

impl ConversationState {
    /// The stored word. Never renamed: closed rows are kept for ever.
    pub fn as_str(self) -> &'static str {
        match self {
            ConversationState::Open => "open",
            ConversationState::Closed => "closed",
        }
    }

    /// The state a stored word names; `None` for a word no version wrote.
    pub fn parse(word: &str) -> Option<Self> {
        [ConversationState::Open, ConversationState::Closed]
            .into_iter()
            .find(|state| state.as_str() == word)
    }
}

/// One conversation as a customer's list shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationRecord {
    /// The session its messages run in: the owner for the default
    /// conversation, `{owner}/{conversation}` for the others.
    pub session: SessionId,
    /// `None` for the default conversation.
    pub conversation: Option<ConversationId>,
    /// The client's title, given at start; the default conversation has none.
    pub title: Option<String>,
    /// When it was started; `None` for the default conversation.
    pub created: Option<Timestamp>,
    /// The time of its last logged event, else `created`; `None` for a
    /// default conversation with nothing logged.
    pub last_activity: Option<Timestamp>,
    pub state: ConversationState,
}

/// The bounds `Conversations::open` checks inside its own lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConversationCaps {
    /// At most this many open conversations per owner, the default one not
    /// counted.
    pub open: usize,
    /// At most this many conversations per owner ever started, closed ones
    /// included: a sanity bound, not a limit a customer should reach.
    pub total: usize,
}

/// What came of starting a conversation. Both refusals stored nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// Started, and this is its record.
    New(ConversationRecord),
    /// The owner already has `cap` open conversations.
    TooManyOpen { cap: usize },
    /// The owner has started `cap` conversations in all.
    TooMany { cap: usize },
}

/// Fact keys under these prefixes are about the customer, so a flow that
/// asks for one still shares it across conversations (Q14, Q16).
// shortcut: a fixed list, upgrade to a `[memory]` setting when a company names
// its customer keys otherwise.
pub const CUSTOMER_KEY_PREFIXES: [&str; 2] = ["customer.", "user."];

/// The customer's fact scope inside a conversation's scope: `Some("web/u1")`
/// for a scope shaped `{bot}/web/{sub}/{conversation}`, else `None`.
///
/// It reads the shape only, and a shape is not proof: a shared-login session
/// named `web/x/c1` has the scope `shared/web/x/c1`, the shape of conversation
/// `c1` of customer `x` on a bot named `shared`. Never use it to decide that a
/// scope is a conversation's; decide from the session id
/// ([`SessionId::web_owner`] naming another session), as the engine does.
pub fn customer_scope(scope: &str) -> Option<&str> {
    let parts = WebParts::of(scope)?;
    let conversation = parts.conversation?;
    scope.get(parts.bot.len() + 1..scope.len() - conversation.len() - 1)
}

/// The three or four segments of a web session id.
struct WebParts<'a> {
    bot: &'a str,
    sub: &'a str,
    conversation: Option<&'a str>,
}

impl<'a> WebParts<'a> {
    /// `{bot}/web/{sub}` or `{bot}/web/{sub}/{conversation}`, with a bot and
    /// a sub that are not empty and a conversation id that parses.
    fn of(id: &'a str) -> Option<Self> {
        let mut segments = id.split('/');
        let bot = segments.next()?;
        let kind = segments.next()?;
        let sub = segments.next()?;
        let conversation = segments.next();
        let shaped = !bot.is_empty()
            && kind == "web"
            && !sub.is_empty()
            && segments.next().is_none()
            && conversation.is_none_or(|c| ConversationId::parse(c).is_some());
        shaped.then_some(WebParts {
            bot,
            sub,
            conversation,
        })
    }
}

/// The parts of a session id `{bot}/{channel}/{subject}` (page plan 3i),
/// read from its shape: what the page lists a session by. A web customer's
/// conversation other than the default one, `{bot}/web/{sub}/{conversation}`,
/// keeps its conversation apart, so its subject is the customer's.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SessionParts {
    /// The first segment: the bot the session belongs to.
    pub bot: String,
    /// The second segment, the way in: `web`, `shared`, `cli`, `try`,
    /// `whatsapp`, `telegram`.
    pub channel: String,
    /// Who the session is with on that channel: the rest of the id, a web
    /// conversation's id left out. A `shared` client's id may hold `/`.
    pub subject: String,
    /// The conversation of a web session other than the customer's default
    /// one; `None` for every other session.
    pub conversation: Option<ConversationId>,
}

/// The channels whose subject is a customer the page lists (page plan 3i,
/// 3k): the others are a shared-token client, the terminal and the test chat.
const CONTACT_CHANNELS: [&str; 3] = ["web", "whatsapp", "telegram"];

impl SessionId {
    /// The parts of this id, or `None` for an odd shape: fewer than three
    /// segments, an empty bot, channel or subject, or a `web` id that is not
    /// `{bot}/web/{sub}` or `{bot}/web/{sub}/{conversation}`.
    pub fn parts(&self) -> Option<SessionParts> {
        let (bot, channel, subject, conversation) = self.split()?;
        Some(SessionParts {
            bot: bot.to_owned(),
            channel: channel.to_owned(),
            subject: subject.to_owned(),
            conversation: conversation.and_then(ConversationId::parse),
        })
    }

    /// The customer this session is with, as `(channel, subject)`: the same
    /// for every bot and every conversation of one customer on one channel,
    /// and the key of their facts (`web/u1`). `None` for a channel that is
    /// not a customer's (`shared`, `cli`, `try`, any other) and for an odd
    /// shape.
    pub fn contact(&self) -> Option<(&str, &str)> {
        let (_bot, channel, subject, _conversation) = self.split()?;
        CONTACT_CHANNELS
            .contains(&channel)
            .then_some((channel, subject))
    }

    /// Bot, channel, subject and a web conversation's id, borrowed; see
    /// [`SessionId::parts`].
    fn split(&self) -> Option<(&str, &str, &str, Option<&str>)> {
        let (bot, rest) = self.0.split_once('/')?;
        let (channel, subject) = rest.split_once('/')?;
        if bot.is_empty() || channel.is_empty() || subject.is_empty() {
            return None;
        }
        if channel != "web" {
            return Some((bot, channel, subject, None));
        }
        let web = WebParts::of(&self.0)?;
        Some((web.bot, channel, web.sub, web.conversation))
    }

    /// A verified web customer's default session: `{bot}/web/{sub}`. The
    /// caller has checked that neither holds `/`.
    pub fn web(bot: &str, sub: &str) -> SessionId {
        SessionId(format!("{bot}/web/{sub}"))
    }

    /// The owner of a web session, `{bot}/web/{sub}`, for the default
    /// conversation and for any other of the same customer. `None` for every
    /// other kind of session and for any other shape.
    pub fn web_owner(&self) -> Option<SessionId> {
        let parts = WebParts::of(&self.0)?;
        Some(SessionId::web(parts.bot, parts.sub))
    }

    /// The session of `conversation` when `self` is a customer's default
    /// web session; `None` for every other session, a conversation's own
    /// included.
    pub fn in_conversation(&self, conversation: &ConversationId) -> Option<SessionId> {
        let parts = WebParts::of(&self.0)?;
        parts
            .conversation
            .is_none()
            .then(|| SessionId(format!("{}/{}", self.0, conversation.as_str())))
    }

    /// The conversation segment of a 4-part web session id.
    pub(crate) fn web_conversation(&self) -> Option<&str> {
        WebParts::of(&self.0)?.conversation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(text: &str) -> ConversationId {
        ConversationId::parse(text).unwrap()
    }

    #[test]
    fn a_web_session_goes_into_a_conversation_and_back_to_its_owner() {
        let owner = SessionId::web("sales", "u1");
        assert_eq!(owner, SessionId("sales/web/u1".into()));
        assert_eq!(owner.web_owner(), Some(owner.clone()));
        let c3 = owner.in_conversation(&c("c3")).unwrap();
        assert_eq!(c3, SessionId("sales/web/u1/c3".into()));
        assert_eq!(c3.web_owner(), Some(owner));
    }

    #[test]
    fn only_a_default_web_session_goes_into_a_conversation() {
        for id in [
            "sales/web/u1/c2",
            "local/shared/a",
            "local/shared/a/b",
            "sales/cli/cli",
            "sales/try/chat-1",
            "sales/whatsapp/420777123456",
            "sales/telegram/123456",
        ] {
            assert_eq!(SessionId(id.into()).in_conversation(&c("c1")), None, "{id}");
        }
    }

    #[test]
    fn a_five_part_or_other_session_has_no_web_owner() {
        for id in [
            "sales/web/u1/c2/c3",
            "sales/web/u1/x",
            "sales/web/",
            "/web/u1",
            "local/shared/a",
            "local/shared/web/u1",
            "sales/cli/cli",
            "sales/try/chat-1",
            "sales/whatsapp/420777123456",
            "sales/telegram/123456",
            "sales",
        ] {
            assert_eq!(SessionId(id.into()).web_owner(), None, "{id}");
        }
    }

    fn parts(bot: &str, channel: &str, subject: &str, conversation: Option<&str>) -> SessionParts {
        SessionParts {
            bot: bot.into(),
            channel: channel.into(),
            subject: subject.into(),
            conversation: conversation.map(c),
        }
    }

    #[test]
    fn each_session_shape_splits_into_bot_channel_subject_and_conversation() {
        for (id, want) in [
            ("sales/web/u1", parts("sales", "web", "u1", None)),
            ("sales/web/u1/c2", parts("sales", "web", "u1", Some("c2"))),
            ("local/shared/a", parts("local", "shared", "a", None)),
            (
                "shared/shared/web/u1/c1",
                parts("shared", "shared", "web/u1/c1", None),
            ),
            ("local/cli/cli", parts("local", "cli", "cli", None)),
            ("sales/try/chat-1", parts("sales", "try", "chat-1", None)),
            (
                "sales/whatsapp/420777123456",
                parts("sales", "whatsapp", "420777123456", None),
            ),
            (
                "sales/whatsapp/CZ.13491208655302741918",
                parts("sales", "whatsapp", "CZ.13491208655302741918", None),
            ),
            (
                "sales/telegram/123456",
                parts("sales", "telegram", "123456", None),
            ),
        ] {
            assert_eq!(SessionId(id.into()).parts(), Some(want), "{id}");
        }
    }

    #[test]
    fn an_odd_session_id_has_no_parts_and_no_contact() {
        for id in [
            "",
            "sales",
            "sales/web",
            "sales/whatsapp/",
            "/web/u1",
            "sales//u1",
            "sales/web/u1/x",
            "sales/web/u1/c2/c3",
            "sales/web//c2",
            "fx-seed-a",
        ] {
            let sid = SessionId(id.into());
            assert_eq!(sid.parts(), None, "{id}");
            assert_eq!(sid.contact(), None, "{id}");
        }
    }

    #[test]
    fn a_contact_drops_the_bot_and_the_conversation() {
        let default = SessionId::web("sales", "u1");
        let c2 = default.in_conversation(&c("c2")).unwrap();
        let other_bot = SessionId::web("returns", "u1");
        assert_eq!(default.contact(), Some(("web", "u1")));
        assert_eq!(c2.contact(), Some(("web", "u1")));
        assert_eq!(other_bot.contact(), Some(("web", "u1")));
        assert_eq!(
            SessionId("sales/whatsapp/420777123456".into()).contact(),
            Some(("whatsapp", "420777123456"))
        );
        assert_eq!(
            SessionId("sales/telegram/123456".into()).contact(),
            Some(("telegram", "123456"))
        );
    }

    #[test]
    fn a_shared_terminal_or_test_chat_session_has_no_contact() {
        for id in [
            "local/shared/a",
            "shared/shared/web/u1/c1",
            "local/cli/cli",
            "sales/try/chat-1",
            "sales/sms/123456",
        ] {
            let sid = SessionId(id.into());
            assert!(sid.parts().is_some(), "{id}");
            assert_eq!(sid.contact(), None, "{id}");
        }
    }

    #[test]
    fn a_conversation_id_is_c_and_digits_with_no_leading_zero() {
        for text in ["c1", "c42", "c1234567890123456789"] {
            assert_eq!(
                ConversationId::parse(text).map(|id| id.0),
                Some(text.into())
            );
        }
        for text in ["c0", "c01", "C1", "c1/x", "", "c", "c12345678901234567890"] {
            assert_eq!(ConversationId::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn only_a_conversation_scope_has_a_customer_scope() {
        assert_eq!(customer_scope("sales/web/u1/c3"), Some("web/u1"));
        for scope in [
            "web/u1",
            "sales/web/u1",
            "sales/web/u1/x",
            "sales/web/u1/c3/c4",
            "shared/a/b",
            "whatsapp/420777123456",
            "global",
        ] {
            assert_eq!(customer_scope(scope), None, "{scope}");
        }
    }
}
