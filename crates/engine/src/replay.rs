//! Replay harness (spec §11): a recorded session log is the fixture. The
//! recorded proposals drive a scripted emitter, recorded tool outcomes drive
//! replay tools, recorded generated replies ride back on the emissions that wrote them — then the
//! re-run log is normalized and diffed against the recording. This is the
//! hard dependency of all future self-improvement (verified-before-write).

use crate::script::ScriptedEmitter;
use crate::store::{InMemoryStore, NoopConsolidator};
use crate::turn::{Engine, EngineConfig};
use async_trait::async_trait;
use nscore::{
    ActionSpec, Channel, ChannelError, Emission, Event, EventKind, EventLog, Guard, HarnessBuilder,
    Incoming, LearnedRules, MemoryStore, Proposal, ReplyPolicy, SessionId, SideEffect, Timestamp,
    Tool, ToolCtx, ToolError, ToolOutcome, ToolOutput, Trust,
};
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("recorded chain broken: {0}")]
    ChainBroken(String),
    #[error("divergence at line {at}: expected `{expected}`, got `{got}`")]
    Divergence {
        at: usize,
        expected: String,
        got: String,
    },
    #[error("replay produced {got} lines, recording has {expected}")]
    LengthMismatch { expected: usize, got: usize },
    #[error("engine error during replay: {0}")]
    Engine(String),
}

/// One normalized line per behavioral event: kind + salient payload.
/// Timestamps and hashes are legitimately different on replay and excluded;
/// so are infrastructure events (`ReplyFailed`), which a replay with recorded
/// doubles cannot reproduce.
pub fn normalize(events: &[Event]) -> Vec<String> {
    events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::ReplyFailed { .. }
            | EventKind::ReplyFlagged { .. }
            | EventKind::ReplyEchoed { .. }
            | EventKind::ReplyCited { .. }
            | EventKind::Summarized { .. }
            | EventKind::ModelCall { .. }
            | EventKind::Graded { .. } => None,
            other => Some(normalize_kind(other)),
        })
        .collect()
}

fn normalize_kind(kind: &EventKind) -> String {
    match kind {
        EventKind::ReplyFailed { .. }
        | EventKind::ReplyFlagged { .. }
        | EventKind::ReplyEchoed { .. }
        | EventKind::ReplyCited { .. }
        | EventKind::Summarized { .. }
        | EventKind::ModelCall { .. }
        | EventKind::Graded { .. } => {
            unreachable!("filtered by normalize")
        }
        EventKind::UserSaid { text } => format!("UserSaid {text}"),
        // FS-4: which flow is on decides the turn's tools, so it is behaviour. The probabilities are
        // left out: a replay reads the recorded answer back, and comparing them would only repeat it.
        EventKind::FlowDecided { on, why, .. } => {
            format!("FlowDecided {} {why:?}", on.as_deref().unwrap_or("-"))
        }
        // M13 T4.1: part of the replayed shape, not infrastructure. What the
        // model chose to tell the user mid-turn is behaviour, so a candidate
        // that changes whether a turn narrates itself has changed the turn
        // and has to fail replay rather than pass it quietly.
        EventKind::Said { text } => format!("Said {text}"),
        EventKind::Proposed { proposal } => format!("Proposed {}", proposal.action),
        EventKind::Rejected { reason, .. } => {
            let variant = match reason {
                nscore::RejectReason::Malformed { .. } => "Malformed",
                nscore::RejectReason::ProviderUnavailable { .. } => "ProviderUnavailable",
                nscore::RejectReason::IllegalAction { .. } => "IllegalAction",
                nscore::RejectReason::GuardDenied { .. } => "GuardDenied",
            };
            format!("Rejected {variant}")
        }
        EventKind::ToolCalled { action, .. } => format!("ToolCalled {action}"),
        EventKind::ToolReturned { outcome, .. } => match outcome {
            ToolOutcome::Ok { .. } => "ToolReturned Ok".into(),
            ToolOutcome::Err { .. } => "ToolReturned Err".into(),
        },
        EventKind::PendingConfirmation { .. } => "PendingConfirmation".into(),
        EventKind::Confirmed { .. } => "Confirmed".into(),
        EventKind::Corrected { .. } => "Corrected".into(),
        EventKind::Settled { policy } => {
            let p = match policy {
                ReplyPolicy::Verbatim { .. } => "Verbatim",
                ReplyPolicy::Template { .. } => "Template",
                ReplyPolicy::Generate => "Generate",
            };
            format!("Settled {p}")
        }
        EventKind::Replied { text } => format!("Replied {text}"),
        // Chat-elements plan: what was offered and answered is behaviour. Labels are left out
        // (they are configuration); ids, purposes and the option or field ids are compared.
        EventKind::Offered { offers } => {
            let parts: Vec<String> = offers.iter().map(offer_line).collect();
            format!("Offered {}", parts.join("; "))
        }
        EventKind::Answered { answer, .. } => {
            let given = match &answer.given {
                nscore::chat::Given::Choice(id) => id.clone(),
                nscore::chat::Given::Form(values) => {
                    values.keys().cloned().collect::<Vec<_>>().join(",")
                }
            };
            format!("Answered {} {given}", answer.element.0)
        }
    }
}

/// `<element id> <purpose> <shape kind> <option or field ids>`, for `normalize`.
fn offer_line(offer: &nscore::chat::Offer) -> String {
    use nscore::chat::{Purpose, Shape};
    let purpose = match &offer.purpose {
        Purpose::Confirm { pending } => format!("confirm:{}", pending.0),
        Purpose::Resume { flow } => format!("resume:{flow}"),
        Purpose::Details { flow } => format!("details:{flow}"),
    };
    let (kind, ids) = match &offer.element.shape {
        Shape::Choices { options } => (
            "choices",
            options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
        ),
        Shape::Form { fields } => (
            "form",
            fields.iter().map(|f| f.role.as_str()).collect::<Vec<_>>(),
        ),
    };
    format!("{} {purpose} {kind} {}", offer.element.id.0, ids.join(","))
}

/// What a replay runs with, beyond the recording itself (spec M5 §4.1).
pub struct ReplayOptions {
    /// Learned rules under test; default: none.
    pub learned: Arc<LearnedRules>,
    /// Plugin guards the recording ran with.
    pub extra_guards: Vec<Box<dyn Guard>>,
    /// Production tool specs: doubles carry the real spec so legality and
    /// validation match production, even for tools the recording never called.
    pub known_specs: Vec<ActionSpec>,
    /// A call with no recorded outcome returns a synthetic Ok instead of
    /// failing — used to check whether a candidate rule "flips" a failure.
    pub synthetic_ok_for_new_calls: bool,
    /// The company's flows the recording ran with (flow-switching plan, FS-5). With them, the
    /// recorded `FlowDecided` answers are read back in order instead of asking a classifier; without
    /// them, a recording that switched flows cannot be rebuilt and diverges.
    pub flows: Option<Arc<nscore::flow::FlowSet>>,
    /// The company's single flow the recording ran with (production runs one flow and no set),
    /// so a replay offers the same details the recording did (chat-elements plan).
    pub flow: Option<Arc<nscore::flow::FlowDef>>,
    /// The engine's labels the recording ran with: an offer's options carry them.
    pub labels: nscore::chat::Labels,
}

impl Default for ReplayOptions {
    fn default() -> Self {
        Self {
            learned: Arc::new(LearnedRules::default()),
            extra_guards: vec![],
            known_specs: vec![],
            synthetic_ok_for_new_calls: false,
            flows: None,
            flow: None,
            labels: nscore::chat::Labels::default(),
        }
    }
}

/// The classifier of a replay: the answers the recording's `FlowDecided` events carry, in order,
/// never a live call (classifier-router JR-5). A recorded decision with no answer reads back as an
/// outage, so the replay reaches the same decision; asking for more than was recorded is refused,
/// and the replay diverges where it happens.
struct RecordedClassifier(Mutex<VecDeque<Option<nscore::Classification>>>);

impl RecordedClassifier {
    /// `None` when no recorded decision asked a classifier, so the replay asks none either.
    ///
    /// A decision asked the classifier exactly when it carries an answer, or when it says no answer
    /// came (`KeptOnError` with no answer is the only outcome of a failed call; `KeptOnError` with
    /// one is a store that could not say whether the flow on waited, flow-closing plan, and the
    /// answer reads back like any other). The others asked nothing: no
    /// classifier, a confirmation turn kept by rule, or an edge that handed the turn to another flow
    /// (`HandedOff`, handoffs plan: the replayed turn reaches the same edge from the recorded tool
    /// outcome and the replayed details). They are skipped here, so the queue stays in step with the
    /// turns that do ask.
    fn from(recorded: &[Event]) -> Option<Self> {
        let answers: VecDeque<Option<nscore::Classification>> = recorded
            .iter()
            .filter_map(|e| match &e.kind {
                EventKind::FlowDecided {
                    why, probabilities, ..
                } if !probabilities.is_empty() || *why == nscore::flow::FlowWhy::KeptOnError => {
                    Some(nscore::Classification::new(probabilities.clone()))
                }
                _ => None,
            })
            .collect();
        (!answers.is_empty()).then(|| Self(Mutex::new(answers)))
    }
}

#[async_trait]
impl nscore::TurnClassifier for RecordedClassifier {
    async fn classify(
        &self,
        _req: &nscore::ClassifyRequest<'_>,
    ) -> Result<nscore::Classification, nscore::ClassifyError> {
        let next = self
            .0
            .lock()
            .map_err(|_| {
                nscore::ClassifyError::Unavailable("the recorded answers are poisoned".into())
            })?
            .pop_front();
        match next {
            Some(Some(answer)) => Ok(answer),
            Some(None) => Err(nscore::ClassifyError::Unavailable(
                "the recording has no answer here".into(),
            )),
            None => Err(nscore::ClassifyError::Malformed(
                "asked for an answer the recording does not have".into(),
            )),
        }
    }
}

pub struct Replayed {
    pub events: Vec<Event>,
}

/// Scripted doubles reconstructed from a recording.
pub struct Doubles {
    pub user_inputs: Vec<String>,
    /// Beside each of `user_inputs`: the pressed answer it carried, if any (chat-elements plan).
    /// A typed answer (an option's number) has none, and its input is the raw text it was typed
    /// as, so a replay takes the typed path again.
    pub answers: Vec<Option<nscore::chat::Answer>>,
    pub emissions: Vec<Emission>,
    pub tools: Vec<Arc<dyn Tool>>,
}

impl Doubles {
    /// The recorded messages as a replay feeds them: each input with the pressed answer beside it.
    pub fn incomings(&self, session: &SessionId) -> Vec<Incoming> {
        self.user_inputs
            .iter()
            .enumerate()
            .map(|(n, text)| Incoming {
                answer: self.answers.get(n).cloned().flatten(),
                ..Incoming::text(session.clone(), text.clone())
            })
            .collect()
    }
}

/// Engine-synthetic actions never need tool doubles.
const SYNTHETIC: [&str; 6] = [
    "remember_fact",
    "ask_clarification",
    "confirm_pending",
    "forget_fact",
    "forget_all",
    "recall",
];

/// Replays one recorded tool: pops the recorded outcomes front-to-back.
struct ReplayTool {
    spec: ActionSpec,
    outcomes: Mutex<VecDeque<ToolOutcome>>,
    synthetic_ok: bool,
}

impl ReplayTool {
    fn new(spec: ActionSpec, outcomes: VecDeque<ToolOutcome>, synthetic_ok: bool) -> Self {
        Self {
            spec,
            outcomes: Mutex::new(outcomes),
            synthetic_ok,
        }
    }
    fn dummy_spec(action: &str) -> ActionSpec {
        ActionSpec {
            name: action.into(),
            description: format!("replay double for {action}"),
            args_schema: serde_json::json!({"type": "object", "properties": {}}),
            side_effect: SideEffect::Pure,
            residual_policy: Default::default(),
            dedupe_tag: None,
        }
    }
}

#[async_trait]
impl Tool for ReplayTool {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }
    async fn call(&self, _a: &serde_json::Value, _c: &ToolCtx) -> Result<ToolOutput, ToolError> {
        match self
            .outcomes
            .lock()
            .expect("replay outcomes lock")
            .pop_front()
        {
            Some(ToolOutcome::Ok { output }) => Ok(output),
            Some(ToolOutcome::Err { kind, detail }) => Err(ToolError::Failed { kind, detail }),
            None if self.synthetic_ok => Ok(ToolOutput {
                summary: "(verified: synthetic ok)".into(),
                artifact: None,
                trust: Trust::System,
            }),
            None => Err(ToolError::Failed {
                kind: "replay".into(),
                detail: "outcome queue exhausted".into(),
            }),
        }
    }
}

struct ReplayChannel;

#[async_trait]
impl Channel for ReplayChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        Err(ChannelError::Closed)
    }
    async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

/// Reconstruct scripted doubles from a recording. Every known spec gets a
/// double carrying the REAL spec (legality/validation match production);
/// recorded actions without a known spec get a permissive dummy spec.
pub fn doubles_from(recorded: &[Event], known_specs: &[ActionSpec], synthetic_ok: bool) -> Doubles {
    let mut user_inputs: Vec<String> = Vec::new();
    let mut answers: Vec<Option<nscore::chat::Answer>> = Vec::new();
    let mut proposals: Vec<Proposal> = Vec::new();
    let mut call_actions: HashMap<u64, String> = HashMap::new(); // call event id -> action
    let mut outcomes: HashMap<String, VecDeque<ToolOutcome>> = HashMap::new();
    let mut last_settled_per_turn: HashMap<u32, ReplyPolicy> = HashMap::new();
    let mut generated_replies: VecDeque<String> = VecDeque::new();
    for e in recorded {
        match &e.kind {
            EventKind::UserSaid { text } => {
                user_inputs.push(text.clone());
                answers.push(None);
            }
            // Right after its `UserSaid`, which holds the readable form the engine composed.
            EventKind::Answered { answer, typed } => match typed {
                Some(raw) => {
                    if let Some(last) = user_inputs.last_mut() {
                        *last = raw.clone();
                    }
                }
                None => {
                    if let Some(last) = answers.last_mut() {
                        *last = Some(answer.clone());
                    }
                }
            },
            EventKind::Proposed { proposal } => proposals.push(proposal.clone()),
            EventKind::ToolCalled { action, .. } => {
                call_actions.insert(e.id.0, action.clone());
            }
            EventKind::ToolReturned { call, outcome } => {
                if let Some(action) = call_actions.get(&call.0) {
                    outcomes
                        .entry(action.clone())
                        .or_default()
                        .push_back(outcome.clone());
                }
            }
            EventKind::Settled { policy } => {
                last_settled_per_turn.insert(e.turn, policy.clone());
            }
            EventKind::Replied { text } => {
                if matches!(
                    last_settled_per_turn.get(&e.turn),
                    Some(ReplyPolicy::Generate)
                ) {
                    generated_replies.push_back(text.clone());
                }
            }
            _ => {}
        }
    }
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    let mut seen: std::collections::HashSet<String> = Default::default();
    for spec in known_specs {
        if SYNTHETIC.contains(&spec.name.as_str()) {
            continue;
        }
        let queue = outcomes.remove(&spec.name).unwrap_or_default();
        seen.insert(spec.name.clone());
        tools.push(Arc::new(ReplayTool::new(spec.clone(), queue, synthetic_ok)));
    }
    for (action, queue) in outcomes {
        if SYNTHETIC.contains(&action.as_str()) || seen.contains(&action) {
            continue;
        }
        tools.push(Arc::new(ReplayTool::new(
            ReplayTool::dummy_spec(&action),
            queue,
            synthetic_ok,
        )));
    }
    // The recorded generated replies ride back in on the emissions that
    // produced them. They were a queue behind a second model until
    // 2026-09-14; with one model writing both the action and the answer, a
    // recorded reply belongs to the emission that ended its turn — which is
    // the `respond_directly` proposal, in the order they were recorded.
    let emissions = proposals
        .into_iter()
        .map(|proposal| {
            let answer = (proposal.action == "respond_directly")
                .then(|| generated_replies.pop_front())
                .flatten();
            Emission {
                proposal,
                answer,
                say: None,
            }
        })
        .collect();
    Doubles {
        user_inputs,
        answers,
        emissions,
        tools,
    }
}

/// Re-feed a recorded session through the engine under `opts` and return
/// the re-run events (no diff). Any behavioral change — engine, guards, or
/// learned rules — shows up in the returned log.
pub async fn replay_with(
    session: SessionId,
    recorded: &[Event],
    opts: ReplayOptions,
) -> Result<Replayed, ReplayError> {
    // 1. The recording itself must be intact.
    EventLog::from_events(session.clone(), recorded.to_vec())
        .verify_chain()
        .map_err(|e| ReplayError::ChainBroken(e.to_string()))?;

    // 2. Assemble a fresh harness over the doubles.
    let d = doubles_from(recorded, &opts.known_specs, opts.synthetic_ok_for_new_calls);
    let incomings = d.incomings(&session);
    let store = Arc::new(InMemoryStore::new());
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(ScriptedEmitter::answering(d.emissions)));
    b.set_memory(store.clone());
    b.set_channel(Box::new(ReplayChannel));
    b.set_consolidator(Box::new(NoopConsolidator));
    for t in d.tools {
        b.add_tool(t);
    }
    for g in opts.extra_guards {
        b.add_guard(g);
    }
    let parts = b.build().map_err(|e| ReplayError::Engine(e.to_string()))?;
    // The interceptor is a live-only mechanism whose outcome the recording
    // already carries (the final Replied); with doubles it must stay off or
    // a re-flag would drain the reply queue.
    let cfg = EngineConfig {
        learned: Arc::new(arc_swap::ArcSwap::new(opts.learned)),
        reply_grounding_check: false,
        // M10 T1.4: a replay runs against a fresh store, so applicability
        // pruning would narrow a set the recording had wider. Never narrow.
        prune_inapplicable: false,
        // FS-5: the flows decide which tools each turn is offered, and the recorded answers decide
        // which flow is on; neither is asked live.
        flow_classifier: opts.flows.as_ref().and_then(|_| {
            RecordedClassifier::from(recorded)
                .map(|c| Arc::new(c) as Arc<dyn nscore::TurnClassifier>)
        }),
        flows: opts.flows,
        flow: opts.flow,
        // Chat-elements plan: a recording that offered or answered an element ran with elements
        // on, and one that did neither gives the same log either way.
        chat_elements: recorded.iter().any(|e| {
            matches!(
                e.kind,
                EventKind::Offered { .. } | EventKind::Answered { .. }
            )
        }),
        labels: opts.labels,
        ..EngineConfig::default()
    };
    let engine = Engine::with_clock(parts, cfg, Box::new(|| Timestamp(0)));

    // 3. Re-feed the user inputs.
    for incoming in incomings {
        engine
            .run_turn(incoming)
            .await
            .map_err(|e| ReplayError::Engine(e.to_string()))?;
    }
    let events = store
        .load(&session)
        .await
        .map_err(|e| ReplayError::Engine(e.to_string()))?;
    Ok(Replayed { events })
}

/// Diff normalized lines: first divergence wins, then length.
pub fn diff(recorded: &[Event], replayed: &[Event]) -> Result<(), ReplayError> {
    let expected = normalize(recorded);
    let got = normalize(replayed);
    for (at, (want, have)) in expected.iter().zip(got.iter()).enumerate() {
        if want != have {
            return Err(ReplayError::Divergence {
                at,
                expected: want.clone(),
                got: have.clone(),
            });
        }
    }
    if expected.len() != got.len() {
        return Err(ReplayError::LengthMismatch {
            expected: expected.len(),
            got: got.len(),
        });
    }
    Ok(())
}

/// Faithful replay: re-run under the recording's guards and no learned rules,
/// then diff against the recording. This is the M4 regression check.
pub async fn replay_session(
    session: SessionId,
    recorded: &[Event],
    extra_guards: Vec<Box<dyn Guard>>,
) -> Result<(), ReplayError> {
    let opts = ReplayOptions {
        extra_guards,
        ..Default::default()
    };
    let r = replay_with(session, recorded, opts).await?;
    diff(recorded, &r.events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::script::{DenyAction, EchoTool};

    struct ClosedChannel;
    #[async_trait::async_trait]
    impl Channel for ClosedChannel {
        async fn recv(&self) -> Result<Incoming, ChannelError> {
            Err(ChannelError::Closed)
        }
        async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
            Ok(())
        }
    }

    async fn record_session(guards: Vec<Box<dyn Guard>>) -> (SessionId, Vec<Event>) {
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId("rec".into());
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(vec![Proposal {
            rationale: "echo".into(),
            action: "echo".into(),
            args: serde_json::json!({"text": "replay me"}),
        }])));
        b.set_memory(store.clone());
        b.set_channel(Box::new(ClosedChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        for g in guards {
            b.add_guard(g);
        }
        let e = Engine::with_clock(
            b.build().unwrap(),
            EngineConfig::default(),
            Box::new(|| Timestamp(42)),
        );
        e.run_turn(Incoming::text(sid.clone(), "please replay me".into()))
            .await
            .unwrap();
        let events = store.load(&sid).await.unwrap();
        (sid, events)
    }

    fn event(id: u64, kind: EventKind) -> Event {
        Event {
            id: nscore::EventId(id),
            parent: None,
            prev_hash: [0; 32],
            turn: 1,
            at: Timestamp(0),
            kind,
        }
    }

    fn pressed() -> nscore::chat::Answer {
        nscore::chat::Answer {
            element: nscore::chat::ElementId("1-1".into()),
            given: nscore::chat::Given::Choice("continue".into()),
        }
    }

    /// Chat-elements plan: a pressed answer is replayed as the message with that answer beside it;
    /// a typed one as the raw text it was typed as, with no answer, so the typed path runs again.
    /// A message with no `Answered` after it carries none, which is every log before CE-2.
    #[test]
    fn doubles_pair_each_answer_with_the_message_before_it() {
        let recorded = vec![
            event(
                1,
                EventKind::UserSaid {
                    text: "hello".into(),
                },
            ),
            event(
                2,
                EventKind::UserSaid {
                    text: "Continue".into(),
                },
            ),
            event(
                3,
                EventKind::Answered {
                    answer: pressed(),
                    typed: None,
                },
            ),
            event(
                4,
                EventKind::UserSaid {
                    text: "Continue".into(),
                },
            ),
            event(
                5,
                EventKind::Answered {
                    answer: pressed(),
                    typed: Some("1".into()),
                },
            ),
        ];
        let d = doubles_from(&recorded, &[], false);
        assert_eq!(d.user_inputs, vec!["hello", "Continue", "1"]);
        assert_eq!(d.answers, vec![None, Some(pressed()), None]);
        let sid = SessionId("s".into());
        let incomings = d.incomings(&sid);
        assert_eq!(incomings[0], Incoming::text(sid.clone(), "hello".into()));
        assert_eq!(incomings[1].answer, Some(pressed()));
        assert_eq!(incomings[1].text, "Continue");
        assert_eq!(incomings[2], Incoming::text(sid, "1".into()));
    }

    /// The two new kinds print as the plan writes them down: ids, purpose and option or field ids,
    /// with no labels (configuration, not behaviour).
    #[test]
    fn normalize_prints_offers_and_answers_without_labels() {
        use nscore::chat::{
            Choice, Element, ElementId, Field, Given, Input, Offer, Purpose, Shape,
        };
        let offered = EventKind::Offered {
            offers: vec![
                Offer {
                    element: Element {
                        id: ElementId("2-1".into()),
                        shape: Shape::Choices {
                            options: vec![
                                Choice {
                                    id: "continue".into(),
                                    label: "Pokračovat".into(),
                                },
                                Choice {
                                    id: "not_now".into(),
                                    label: "Teď ne".into(),
                                },
                            ],
                        },
                    },
                    purpose: Purpose::Resume {
                        flow: "returns".into(),
                    },
                },
                Offer {
                    element: Element {
                        id: ElementId("2-2".into()),
                        shape: Shape::Form {
                            fields: vec![Field {
                                role: "order_id".into(),
                                label: "Order number".into(),
                                input: Input::Text,
                            }],
                        },
                    },
                    purpose: Purpose::Details {
                        flow: "returns".into(),
                    },
                },
            ],
        };
        let form = nscore::chat::Answer {
            element: ElementId("2-2".into()),
            given: Given::Form(
                [
                    ("order_id".to_string(), "ZR-1".to_string()),
                    ("email".to_string(), "a@b.cz".to_string()),
                ]
                .into(),
            ),
        };
        let lines = normalize(&[
            event(1, offered),
            event(
                2,
                EventKind::Answered {
                    answer: form,
                    typed: None,
                },
            ),
        ]);
        assert_eq!(
            lines,
            vec![
                "Offered 2-1 resume:returns choices continue,not_now; 2-2 details:returns form order_id",
                "Answered 2-2 email,order_id",
            ]
        );
    }

    #[tokio::test]
    async fn faithful_replay_of_a_recorded_session_passes() {
        let (sid, events) = record_session(vec![]).await;
        replay_session(sid, &events, vec![]).await.unwrap();
    }

    #[tokio::test]
    async fn replay_detects_behavioral_divergence() {
        // Recorded WITH a guard that denied echo; replayed WITHOUT it,
        // the engine now executes echo instead of rejecting -> divergence.
        let guard: Box<dyn Guard> = Box::new(DenyAction {
            action: "echo".into(),
            reason: "no".into(),
        });
        let (sid, events) = record_session(vec![guard]).await;
        let err = replay_session(sid, &events, vec![]).await.unwrap_err();
        assert!(matches!(
            err,
            ReplayError::Divergence { .. } | ReplayError::LengthMismatch { .. }
        ));
    }

    #[tokio::test]
    async fn replay_refuses_a_tampered_recording() {
        let (sid, mut events) = record_session(vec![]).await;
        if let EventKind::UserSaid { text } = &mut events[0].kind {
            *text = "TAMPERED".into();
        }
        let err = replay_session(sid, &events, vec![]).await.unwrap_err();
        assert!(matches!(err, ReplayError::ChainBroken(_)));
    }

    #[tokio::test]
    async fn replay_with_returns_events_and_replay_session_is_its_wrapper() {
        let (sid, events) = record_session(vec![]).await;
        let r = replay_with(sid.clone(), &events, ReplayOptions::default())
            .await
            .unwrap();
        assert_eq!(normalize(&r.events), normalize(&events));
        assert!(diff(&events, &r.events).is_ok());
        replay_session(sid, &events, vec![]).await.unwrap();
    }

    #[tokio::test]
    async fn learned_alias_flips_a_recorded_illegal_action_into_a_call() {
        // Record a session where the emitter proposed "eko" (illegal) then gave up.
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId("flip".into());
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(vec![Proposal {
            rationale: "typo".into(),
            action: "eko".into(),
            args: serde_json::json!({"text": "hi"}),
        }])));
        b.set_memory(store.clone());
        b.set_channel(Box::new(ClosedChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        let e = Engine::with_clock(
            b.build().unwrap(),
            EngineConfig::default(),
            Box::new(|| Timestamp(1)),
        );
        e.run_turn(Incoming::text(sid.clone(), "say hi".into()))
            .await
            .unwrap();
        let recorded = store.load(&sid).await.unwrap();
        let rejected_at = normalize(&recorded)
            .iter()
            .position(|l| l == "Rejected IllegalAction")
            .unwrap();

        // echo was never called in the recording, so the double only exists
        // because known_specs carries it; the call has no recorded outcome.
        let opts = ReplayOptions {
            learned: Arc::new(nscore::LearnedRules {
                alias_action: vec![nscore::AliasAction {
                    from: "eko".into(),
                    to: "echo".into(),
                }],
                ..Default::default()
            }),
            known_specs: vec![EchoTool::new().spec().clone()],
            synthetic_ok_for_new_calls: true,
            ..Default::default()
        };
        let r = replay_with(sid, &recorded, opts).await.unwrap();
        assert_eq!(normalize(&r.events)[rejected_at], "ToolCalled echo");
        assert_eq!(normalize(&r.events)[rejected_at + 1], "ToolReturned Ok");
    }

    /// An irreversible tool with no dry run, so the confirmation question a
    /// recording asked is the one its replay double asks too.
    struct Wipe(ActionSpec);

    impl Wipe {
        fn new() -> Self {
            Self(ActionSpec {
                name: "wipe".into(),
                description: "wipe the database".into(),
                args_schema: serde_json::json!({"type": "object", "properties": {}}),
                side_effect: SideEffect::Irreversible,
                residual_policy: Default::default(),
                dedupe_tag: None,
            })
        }
    }

    #[async_trait]
    impl Tool for Wipe {
        fn spec(&self) -> &ActionSpec {
            &self.0
        }
        async fn call(
            &self,
            _a: &serde_json::Value,
            _c: &ToolCtx,
        ) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput {
                summary: "wiped".into(),
                artifact: None,
                trust: Trust::System,
            })
        }
    }

    #[tokio::test]
    async fn a_call_confirmed_after_staging_under_an_alias_replays_faithfully() {
        let rules = Arc::new(LearnedRules {
            alias_action: vec![nscore::AliasAction {
                from: "wype".into(),
                to: "wipe".into(),
            }],
            ..Default::default()
        });
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId("confirm-alias".into());
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(vec![
            Proposal {
                rationale: "wipe".into(),
                action: "wype".into(),
                args: serde_json::json!({}),
            },
            Proposal {
                rationale: "user confirmed".into(),
                action: "confirm_pending".into(),
                args: serde_json::json!({}),
            },
        ])));
        b.set_memory(store.clone());
        b.set_channel(Box::new(ClosedChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(Wipe::new()));
        let cfg = EngineConfig {
            learned: Arc::new(arc_swap::ArcSwap::new(rules.clone())),
            ..EngineConfig::default()
        };
        let e = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(1)));
        for text in ["wipe it", "yes"] {
            e.run_turn(Incoming::text(sid.clone(), text.into()))
                .await
                .unwrap();
        }
        let recorded = store.load(&sid).await.unwrap();
        assert!(normalize(&recorded).contains(&"ToolCalled wipe".to_string()));

        let opts = ReplayOptions {
            learned: rules,
            known_specs: vec![Wipe::new().spec().clone()],
            ..Default::default()
        };
        let r = replay_with(sid, &recorded, opts).await.unwrap();
        diff(&recorded, &r.events).unwrap();
    }

    #[tokio::test]
    async fn without_synthetic_ok_a_new_call_errors() {
        let (_sid, events) = record_session(vec![]).await;
        // Strip the recorded echo outcome so the double's queue is empty
        // (the chain is broken now, so build doubles directly, no replay).
        let stripped: Vec<Event> = events
            .iter()
            .filter(|e| !matches!(e.kind, EventKind::ToolReturned { .. }))
            .cloned()
            .collect();
        let ctx = || ToolCtx {
            session: SessionId("s".into()),
            artifacts: None,
        };
        let d = doubles_from(&stripped, &[EchoTool::new().spec().clone()], false);
        let echo = d.tools.iter().find(|t| t.spec().name == "echo").unwrap();
        let out = echo.call(&serde_json::json!({"text": "x"}), &ctx()).await;
        assert!(
            matches!(out, Err(ToolError::Failed { ref detail, .. }) if detail.contains("exhausted"))
        );
        let d = doubles_from(&stripped, &[EchoTool::new().spec().clone()], true);
        let echo = d.tools.iter().find(|t| t.spec().name == "echo").unwrap();
        let out = echo
            .call(&serde_json::json!({"text": "x"}), &ctx())
            .await
            .unwrap();
        assert!(out.summary.contains("synthetic ok"));
    }
}
