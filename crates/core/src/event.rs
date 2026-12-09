use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EventId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionId(pub String);

impl SessionId {
    /// The id as a log line prints it (WhatsApp plan, Q2 and N14): a last
    /// segment of 8 or more digits, a customer's phone number, shows as `…`
    /// and its last 4 digits; a WhatsApp business-scoped id (`CZ.1349…`)
    /// shows its country, `.…` and its last 4. Any other id prints whole.
    /// A web conversation's id masks its customer's segment the same way and
    /// keeps the conversation: `sales/web/…3456/c2` (conversations plan, S3).
    /// The full id stays in the store.
    pub fn masked(&self) -> String {
        if let (Some(owner), Some(conversation)) = (self.web_owner(), self.web_conversation()) {
            return format!("{}/{conversation}", owner.masked());
        }
        let (head, last) = match self.0.rsplit_once('/') {
            Some((head, last)) => (Some(head), last),
            None => (None, self.0.as_str()),
        };
        let shown = if last.len() >= 8 && last.bytes().all(|b| b.is_ascii_digit()) {
            format!("…{}", &last[last.len() - 4..])
        } else if let Some(country) = business_scoped_country(last) {
            format!("{country}.…{}", &last[last.len() - 4..])
        } else {
            return self.0.clone();
        };
        match head {
            Some(head) => format!("{head}/{shown}"),
            None => shown,
        }
    }
}

/// The country of a WhatsApp business-scoped user id: two capital letters,
/// a dot, then at least 8 letters, digits or dots (`US.ENT.…` for a parent
/// id). `None` for anything else.
fn business_scoped_country(segment: &str) -> Option<&str> {
    let (country, rest) = segment.split_once('.')?;
    let shaped = country.len() == 2
        && country.bytes().all(|b| b.is_ascii_uppercase())
        && rest.len() >= 8
        && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.');
    shaped.then_some(country)
}

/// Unix milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Timestamp(pub u64);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum EventKind {
    UserSaid {
        text: String,
    },
    Proposed {
        proposal: crate::action::Proposal,
    },
    Rejected {
        proposal_of: EventId,
        reason: crate::action::RejectReason,
    },
    ToolCalled {
        action: String,
        args: Vec<(String, crate::value::TaggedValue)>,
    },
    ToolReturned {
        call: EventId,
        outcome: crate::action::ToolOutcome,
    },
    PendingConfirmation {
        proposal_of: EventId,
        staged: Option<crate::action::StagedEffect>,
    },
    Confirmed {
        pending: EventId,
    },
    Corrected {
        target: Option<EventId>,
        text: String,
    },
    Settled {
        policy: crate::action::ReplyPolicy,
    },
    /// M13 T4.1: something the model told the user *during* the turn, before
    /// the turn had an answer — "let me check the database for that product",
    /// said while it checks.
    ///
    /// Not a `Replied`. A turn has exactly one answer and every counter, the
    /// verbatim window and the grader all rest on that; a second `Replied`
    /// would make a turn that spoke twice read as two turns that each
    /// answered once. This is the turn talking, not the turn ending, and the
    /// loop goes round after it.
    ///
    /// Already delivered by the time it is logged, which is the point of it:
    /// it is sent before the action it announces runs, so the user is not
    /// watching silence. That also means no check can hold it back — see the
    /// grounding note in the M13 plan.
    Said {
        text: String,
    },
    Replied {
        text: String,
    },
    /// The turn settled on `Generate` holding no drafted answer (there has
    /// been no second reply model since 2026-09-14, so this is the only way
    /// it fails); the fallback `Replied` follows. Infrastructure, not
    /// behavior: replay ignores it (the recorded reply is replayed as if it
    /// had succeeded).
    ReplyFailed {
        detail: String,
    },
    /// The grounding check (M6 §4.5) found `spans` in the draft that nothing
    /// in the reply context supports. Logged only: the draft is sent as
    /// written. Infrastructure: replay ignores it.
    ReplyFlagged {
        draft: String,
        spans: Vec<String>,
    },
    /// The echo check found that the draft was `ratio` lifted out of its own
    /// prompt — `span` is the longest copied run. Logged only: the draft is
    /// sent as written. The mirror of `ReplyFlagged`:
    /// that one catches invention, this one catches copying, and only the
    /// pair of them bounds a reply on both sides. Infrastructure: replay
    /// ignores it.
    ReplyEchoed {
        draft: String,
        span: String,
        ratio: f32,
    },
    /// Which reference parts the final reply drew on (M9 T4.2): `persona`,
    /// `trace`, `fact:<key>`, `summary`, `window:<turn>`, `guidance:<hash>`,
    /// `obligations`. Written only when the list is non-empty.
    ///
    /// The backward arrow's second input. A grade says a turn went well; this
    /// says *what was in the prompt when it did*, at the granularity the
    /// forgetting decision needs — `ContextManifest` records what was shown,
    /// and only the pair of them can tell a fact that earned its place from
    /// one that merely occupied it. Infrastructure exactly like
    /// [`EventKind::Graded`]: replay ignores it, the fold does not turn it
    /// into a `did:` line, and no context ever contains it.
    ReplyCited {
        sources: Vec<String>,
    },
    /// Rolling summary of the turns outside the window (M6 §5.1), written
    /// off the user's critical path. In the log because it is what the
    /// models were shown; excluded from replay diffs (derived prose whose
    /// cadence is configuration).
    Summarized {
        summary: crate::memory::SessionSummary,
    },
    /// What one provider call cost and what it was shown (M6 §9, M7 T0.1).
    /// Infrastructure: replay ignores it, the fold does not turn it into a
    /// `did:` line, and no context ever contains it — measuring a turn must
    /// not change it.
    ModelCall {
        usage: crate::usage::Usage,
        /// Boxed because it is by far the largest payload of any kind
        /// (`clippy::large_enum_variant`); serde writes a `Box<T>` exactly as
        /// a `T`, so stored logs read back unchanged.
        manifest: Box<crate::usage::ContextManifest>,
    },
    /// What an evaluator made of one turn (M8 T2.3a, M9 T1.1).
    ///
    /// A grade is a *recorded value*, the way Temporal records a
    /// `SideEffect`: the pass computes it once, writes it here, and every
    /// later reader — a second pass, the notes gate, a replay — reads the
    /// record instead of asking a scorer again. Without that, replaying a
    /// Rust session would need a Python service running, and a weight change
    /// would silently rewrite history.
    ///
    /// `by` is the evaluator's id and `revision` its model or cut string, so
    /// drift shows up as a diff instead of disappearing into a number — the
    /// `MutableSideEffect` half. Infrastructure, exactly like
    /// [`EventKind::ModelCall`]: replay ignores it, the fold does not turn it
    /// into a `did:` line, and no context ever contains it — grading a turn
    /// must not change it.
    Graded {
        turn: u32,
        grade: Grade,
        by: String,
        revision: String,
    },
    /// Which of the company's flows is on after this turn's decision, why, and the classifier's
    /// answer it was decided on (flow-switching plan, FS-4). A recorded value like [`EventKind::Graded`]:
    /// a later turn and a replay read the last one instead of asking the classifier again. Unlike a
    /// grade it is behaviour, since the flow on decides which tools the turn is offered, so replay
    /// compares `on` and `why` (not the probabilities, which a replay reads back unchanged anyway).
    FlowDecided {
        on: Option<String>,
        why: crate::flow::FlowWhy,
        /// Empty when nothing was asked or no answer came.
        probabilities: std::collections::BTreeMap<String, crate::router::Permille>,
    },
    /// The elements a reply carried and what each is for (chat-elements plan), appended just
    /// before its `Replied`. Behaviour: replay compares it. Written only while a company has
    /// `[chat] elements` on; a binary older than this kind cannot open a log that holds one.
    Offered {
        offers: Vec<crate::chat::Offer>,
    },
    /// An answer to an offered element as the engine resolved it, right after its `UserSaid`
    /// (which holds the readable form the engine composed). `typed` is the raw text when the
    /// customer typed an option's number instead of pressing it.
    Answered {
        answer: crate::chat::Answer,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        typed: Option<String>,
    },
}

/// One evaluator's verdict on one turn, in the only vocabulary the log keeps.
///
/// The issue kinds travel as strings on purpose: `nscore` sits underneath
/// `nsevolution`, and a log format that named `nsevolution::Issue` would make
/// the event schema a hostage of the lane's enum. A reader that wants the
/// enum back parses the string; a reader that only wants "did this turn go
/// wrong" reads `ok`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Grade {
    pub ok: bool,
    #[serde(default)]
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub id: EventId,
    pub parent: Option<EventId>,
    #[serde(with = "hash_serde")]
    pub prev_hash: [u8; 32],
    pub turn: u32,
    pub at: Timestamp,
    pub kind: EventKind,
}

/// Rejected proposals bucketed by the guard or parse step that fired, and
/// the proposals they are rated against (M10 T0.2).
///
/// Every rejection is a request already spent — the emitter was called, the
/// provider answered, and the answer was thrown away — so the count that
/// matters is not "how many rejections" but "how many per hundred things the
/// emitter proposed". On the recorded 21-turn desktop log that rate is 11.1,
/// and six of the nine are `repeat_gate`: the model re-proposing a call the
/// trace already shows as done. Which bucket is largest decides what to fix,
/// and the buckets are different fixes — a `repeat_gate` loop is prompt-side,
/// a `Malformed` is the schema, an `IllegalAction` is the legal set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RejectionTally {
    /// `Proposed` events, the denominator. Every one of them cost a request.
    pub proposals: usize,
    /// Reason label to count, ordered by label so a report is stable; the
    /// rendered line reorders by size.
    pub by_reason: std::collections::BTreeMap<String, usize>,
}

impl RejectionTally {
    pub fn rejections(&self) -> usize {
        self.by_reason.values().sum()
    }

    /// Rejections per hundred proposals, or `None` when nothing was
    /// proposed — a rate over an empty denominator is not zero, it is
    /// absent, and printing `0.0` would read as a session that proposed
    /// cleanly.
    pub fn per_hundred(&self) -> Option<f64> {
        (self.proposals > 0).then(|| 100.0 * self.rejections() as f64 / self.proposals as f64)
    }

    /// Largest bucket first, ties by label, then the rate. One line, because
    /// both readers of it (`ns-app budget`'s footer and the evolution pass's
    /// report) print it among other one-line numbers.
    pub fn line(&self) -> String {
        if self.proposals == 0 {
            return "no proposals in this log".to_string();
        }
        let rate = self.per_hundred().unwrap_or_default();
        if self.by_reason.is_empty() {
            return format!("none — 0.0 per 100 proposals ({} proposed)", self.proposals);
        }
        let mut buckets: Vec<(&String, &usize)> = self.by_reason.iter().collect();
        buckets.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        let list: Vec<String> = buckets.iter().map(|(k, n)| format!("{k} {n}")).collect();
        format!(
            "{} \u{2014} {rate:.1} per 100 proposals ({} proposed)",
            list.join(", "),
            self.proposals
        )
    }
}

/// The bucket one rejection falls in. A `GuardDenied` is labelled by the
/// guard that fired, because "GuardDenied 6" names no fix; the other three
/// are labelled by the variant, because the variant *is* the step that
/// failed.
pub fn reject_bucket(reason: &crate::action::RejectReason) -> String {
    match reason {
        crate::action::RejectReason::GuardDenied { guard, .. } => guard.clone(),
        crate::action::RejectReason::IllegalAction { .. } => "IllegalAction".to_string(),
        crate::action::RejectReason::Malformed { .. } => "Malformed".to_string(),
        crate::action::RejectReason::ProviderUnavailable { .. } => {
            "ProviderUnavailable".to_string()
        }
    }
}

/// How the emitter labels a proposal it built from plain text because the
/// model ignored `tool_choice: "required"` (M12 T1.3).
///
/// Lives here rather than in `nsllm` because the counter that reads it is
/// here: the rationale in the log is the only trace such a call leaves, and
/// the writer and the reader must agree on one string.
pub const TEXT_FALLBACK_PREFIX: &str = "model answered in text:";

/// How the emitter labels a proposal whose text *is* the reply, because a
/// chat-tier act-or-answer call chose to answer rather than act (M12 T4.2).
///
/// Here for the same reason as [`TEXT_FALLBACK_PREFIX`], and distinct from
/// it on purpose: a fallback is a request that bought nothing, and this is a
/// request that bought the whole turn.
pub const ANSWERED_IN_EMITTER_PREFIX: &str = "answered in the emitter call:";

/// How the obligation check labels the span it writes into `ReplyFlagged`.
///
/// Both checks write that event, and they are different findings: the
/// grounding one says the reply stated something nothing showed it, this one
/// says the reply answered something the user did not ask about instead of
/// something they did. A reader counting fabrications must be able to leave
/// this one out, which is the whole reason it is a named prefix rather than
/// a sentence written at the call site.
pub const UNADDRESSED_PREFIX: &str = "not yet addressed:";

/// How many proposals in this log came from the emitter's text fallback.
///
/// A fallback is a request that bought no tool call, so it belongs next to
/// the rejection rate: both say what the day's request budget was spent on
/// without getting an action for it.
pub fn text_fallbacks(events: &[Event]) -> u32 {
    events
        .iter()
        .filter(|e| match &e.kind {
            EventKind::Proposed { proposal } => {
                proposal.rationale.starts_with(TEXT_FALLBACK_PREFIX)
            }
            _ => false,
        })
        .count() as u32
}

/// Count `Proposed` and bucket `Rejected` over one session's events.
///
/// Pure over the slice so both callers share one definition of the number:
/// a rate that meant one thing in `ns-app budget` and another in the
/// evolution pass would be worse than no rate at all.
pub fn tally_rejections(events: &[Event]) -> RejectionTally {
    let mut tally = RejectionTally::default();
    for e in events {
        match &e.kind {
            EventKind::Proposed { .. } => tally.proposals += 1,
            EventKind::Rejected { reason, .. } => {
                *tally.by_reason.entry(reject_bucket(reason)).or_default() += 1;
            }
            _ => {}
        }
    }
    tally
}

/// Serialize [u8; 32] as lowercase hex.
pub(crate) mod hash_serde {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(h: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        let hex: String = h.iter().map(|b| format!("{b:02x}")).collect();
        s.serialize_str(&hex)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        if s.len() != 64 {
            return Err(serde::de::Error::custom("hash must be 64 hex chars"));
        }
        let mut out = [0u8; 32];
        for (i, byte) in out.iter_mut().enumerate() {
            *byte =
                u8::from_str_radix(&s[2 * i..2 * i + 2], 16).map_err(serde::de::Error::custom)?;
        }
        Ok(out)
    }
}

fn event_hash(e: &Event) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    let json = serde_json::to_vec(e).expect("event serialization is infallible");
    let mut h = Sha256::new();
    h.update(&json);
    h.finalize().into()
}

#[derive(Debug, Clone)]
pub struct EventLog {
    session: SessionId,
    events: Vec<Event>,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum ChainError {
    #[error("hash chain broken at event {id:?}")]
    BrokenAt { id: EventId },
}

impl EventLog {
    pub fn new(session: SessionId) -> Self {
        Self {
            session,
            events: Vec::new(),
        }
    }

    pub fn from_events(session: SessionId, events: Vec<Event>) -> Self {
        Self { session, events }
    }

    pub fn session(&self) -> &SessionId {
        &self.session
    }

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn next_id(&self) -> EventId {
        EventId(self.events.last().map(|e| e.id.0 + 1).unwrap_or(1))
    }

    pub fn append(&mut self, turn: u32, at: Timestamp, kind: EventKind) -> &Event {
        let prev_hash = self.events.last().map(event_hash).unwrap_or([0u8; 32]);
        let e = Event {
            id: self.next_id(),
            parent: None,
            prev_hash,
            turn,
            at,
            kind,
        };
        self.events.push(e);
        self.events.last().unwrap()
    }

    pub fn verify_chain(&self) -> Result<(), ChainError> {
        let mut prev: Option<&Event> = None;
        for e in &self.events {
            let expected = prev.map(event_hash).unwrap_or([0u8; 32]);
            if e.prev_hash != expected {
                return Err(ChainError::BrokenAt { id: e.id });
            }
            prev = Some(e);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M12 T1.3. The text fallback is a silent tax: the emitter asked for a
    /// tool call, got prose, and turned it into `respond_directly` without
    /// anything counting how often that happened. The rationale the emitter
    /// writes is the only record in the log, so the counter reads it, and
    /// only a rationale that *starts* with the prefix counts - a model that
    /// quotes the phrase mid-sentence is not a fallback.
    #[test]
    fn a_text_fallback_is_counted_from_the_recorded_rationale() {
        let mut log = EventLog::new(SessionId("s1".into()));
        let propose = |rationale: &str| EventKind::Proposed {
            proposal: crate::action::Proposal {
                action: "respond_directly".into(),
                args: serde_json::json!({}),
                rationale: rationale.into(),
            },
        };
        assert_eq!(text_fallbacks(log.events()), 0);
        log.append(
            0,
            Timestamp(1),
            propose(&format!("{TEXT_FALLBACK_PREFIX} the time is 10:41")),
        );
        log.append(0, Timestamp(2), propose("the user asked for the time"));
        log.append(
            1,
            Timestamp(3),
            propose(&format!("{TEXT_FALLBACK_PREFIX} nothing to do")),
        );
        // Mid-sentence, and a different event kind: neither is a fallback.
        log.append(
            1,
            Timestamp(4),
            propose("I would say model answered in text: but I did not"),
        );
        log.append(1, Timestamp(5), EventKind::Replied { text: "ok".into() });
        assert_eq!(text_fallbacks(log.events()), 2);
    }

    #[test]
    fn append_chains_hashes_and_verifies() {
        let mut log = EventLog::new(SessionId("s1".into()));
        log.append(0, Timestamp(1), EventKind::UserSaid { text: "a".into() });
        log.append(0, Timestamp(2), EventKind::Replied { text: "b".into() });
        log.append(1, Timestamp(3), EventKind::UserSaid { text: "c".into() });
        assert_eq!(log.events().len(), 3);
        assert_eq!(log.events()[0].prev_hash, [0u8; 32]);
        assert_ne!(log.events()[1].prev_hash, [0u8; 32]);
        assert!(log.verify_chain().is_ok());
    }

    #[test]
    fn tampering_breaks_the_chain() {
        let mut log = EventLog::new(SessionId("s1".into()));
        log.append(0, Timestamp(1), EventKind::UserSaid { text: "a".into() });
        log.append(0, Timestamp(2), EventKind::Replied { text: "b".into() });
        let mut events = log.events().to_vec();
        events[0].kind = EventKind::UserSaid {
            text: "TAMPERED".into(),
        };
        let tampered = EventLog::from_events(SessionId("s1".into()), events);
        assert!(matches!(
            tampered.verify_chain(),
            Err(ChainError::BrokenAt { id: EventId(2) })
        ));
    }

    #[test]
    fn event_serde_round_trip() {
        let e = Event {
            id: EventId(1),
            parent: None,
            prev_hash: [0u8; 32],
            turn: 0,
            at: Timestamp(1_756_700_000_000),
            kind: EventKind::UserSaid {
                text: "ahoj".into(),
            },
        };
        let json = serde_json::to_string(&e).unwrap();
        let back: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(e, back);
    }

    /// M9 T1.1. Events are hash-chained over their serialized JSON, so the
    /// only safe way to add a grade is a new event appended after the ones
    /// that exist. A log written before `Graded` did must therefore still
    /// parse, unchanged, byte for byte.
    #[test]
    fn an_old_log_without_graded_events_still_parses() {
        let json = r#"{"id":1,"parent":null,"prev_hash":"0000000000000000000000000000000000000000000000000000000000000000","turn":3,"at":1756700000000,"kind":{"type":"UserSaid","text":"ahoj"}}"#;
        let e: Event = serde_json::from_str(json).unwrap();
        assert_eq!(e.turn, 3);
        assert!(matches!(e.kind, EventKind::UserSaid { .. }));
        assert_eq!(serde_json::to_string(&e).unwrap(), json);
    }

    #[test]
    fn a_graded_event_round_trips() {
        let e = Event {
            id: EventId(7),
            parent: None,
            prev_hash: [0u8; 32],
            turn: 4,
            at: Timestamp(1_756_700_000_000),
            kind: EventKind::Graded {
                turn: 4,
                grade: Grade {
                    ok: false,
                    issues: vec!["ungrounded".into()],
                },
                by: "symbolic".into(),
                revision: "n/a".into(),
            },
        };
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains(r#""type":"Graded""#), "{json}");
        let back: Event = serde_json::from_str(&json).unwrap();
        assert_eq!(e, back);
        // Appending it leaves every earlier event's hash alone.
        let mut log = EventLog::new(SessionId("s1".into()));
        log.append(1, Timestamp(1), EventKind::UserSaid { text: "a".into() });
        let before = log.events()[0].clone();
        log.append(1, Timestamp(2), e.kind.clone());
        assert_eq!(log.events()[0], before);
        assert!(log.verify_chain().is_ok());
    }

    /// A grade written by an evaluator that recorded no issue list at all.
    #[test]
    fn a_grade_without_issues_defaults_to_empty() {
        let g: Grade = serde_json::from_str(r#"{"ok":true}"#).unwrap();
        assert!(g.ok && g.issues.is_empty());
    }

    #[test]
    fn a_number_is_shown_by_its_last_four_digits() {
        let sid = SessionId("sales/whatsapp/420777123456".into());
        assert_eq!(sid.masked(), "sales/whatsapp/…3456");
        assert_eq!(SessionId("12345678".into()).masked(), "…5678");
    }

    #[test]
    fn a_web_conversation_masks_its_number_and_keeps_the_conversation() {
        let sid = SessionId("sales/web/420777123456/c2".into());
        assert_eq!(sid.masked(), "sales/web/…3456/c2");
    }

    #[test]
    fn a_web_session_is_shown_whole() {
        let sid = SessionId("sales/web/9f2c4a1e".into());
        assert_eq!(sid.masked(), "sales/web/9f2c4a1e");
    }

    #[test]
    fn a_short_or_mixed_subject_is_shown_whole() {
        for id in [
            "sales/whatsapp/1234567",
            "sales/whatsapp/42077712345a",
            "sales/whatsapp/",
            "sales/whatsapp/+420777123456",
            "sales/whatsapp/CZ.1234567",
            "sales/whatsapp/cz.13491208655302741918",
            "sales/web/v-7f3a9c.0123456789",
        ] {
            assert_eq!(SessionId(id.into()).masked(), id);
        }
    }

    #[test]
    fn a_business_scoped_id_is_shown_by_its_country_and_last_four() {
        let sid = SessionId("sales/whatsapp/CZ.13491208655302741918".into());
        assert_eq!(sid.masked(), "sales/whatsapp/CZ.…1918");
        let parent = SessionId("sales/whatsapp/US.ENT.11815799212886844830".into());
        assert_eq!(parent.masked(), "sales/whatsapp/US.…4830");
    }
}
