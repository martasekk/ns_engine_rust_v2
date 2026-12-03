//! A side question leaves a waiting flow, which is paused for a few turns and offered back; a
//! closing leaves it with nothing paused (flow-closing plan, FC-3).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::flow::{FlowDef, FlowSet, FlowWhy, Pause};
use nscore::*;
use nsengine::replay::{diff, replay_with, ReplayOptions};
use nsengine::script::*;
use nsengine::state::fold;
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

struct NullChannel;
#[async_trait::async_trait]
impl Channel for NullChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        Err(ChannelError::Closed)
    }
    async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

/// Per emitter call: the legal action names, and the guidance lines shown.
type Seen = Arc<Mutex<Vec<(Vec<String>, Vec<String>)>>>;

/// Records each emitter call, proposes what is queued, and answers when nothing is.
struct Probe {
    seen: Seen,
    queued: Arc<Mutex<VecDeque<(&'static str, serde_json::Value)>>>,
}

#[async_trait::async_trait]
impl Emitter for Probe {
    async fn propose(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        let names = legal.actions.iter().map(|a| a.name.clone()).collect();
        self.seen
            .lock()
            .unwrap()
            .push((names, ctx.guidance.clone()));
        let (action, args) = self
            .queued
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(("respond_directly", json!({})));
        Ok(Proposal {
            rationale: "".into(),
            action: action.into(),
            args,
        })
    }
}

/// A registered tool, `other`, that no flow needs a detail for.
struct OtherTool(ActionSpec);

#[async_trait::async_trait]
impl Tool for OtherTool {
    fn spec(&self) -> &ActionSpec {
        &self.0
    }
    async fn call(
        &self,
        _args: &serde_json::Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput {
            summary: "other".into(),
            artifact: None,
            trust: Trust::System,
        })
    }
}

fn other_tool() -> OtherTool {
    OtherTool(ActionSpec {
        name: "other".into(),
        description: "another tool".into(),
        args_schema: json!({"type": "object", "properties": {}}),
        side_effect: SideEffect::Pure,
        residual_policy: Default::default(),
        dedupe_tag: None,
    })
}

/// The in-memory store, whose `facts` can be made to fail.
struct FlakyFacts {
    inner: Arc<InMemoryStore>,
    fail: AtomicBool,
}

#[async_trait::async_trait]
impl MemoryStore for FlakyFacts {
    async fn append(&self, s: &SessionId, events: &[Event]) -> Result<(), StoreError> {
        self.inner.append(s, events).await
    }
    async fn load(&self, s: &SessionId) -> Result<Vec<Event>, StoreError> {
        self.inner.load(s).await
    }
    async fn search_turns(
        &self,
        s: &SessionId,
        q: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError> {
        self.inner.search_turns(s, q, k).await
    }
    async fn put_session_digest(&self, d: &SessionDigest) -> Result<(), StoreError> {
        self.inner.put_session_digest(d).await
    }
    async fn session_digests(&self, s: &str, n: usize) -> Result<Vec<SessionDigest>, StoreError> {
        self.inner.session_digests(s, n).await
    }
    async fn search_digests(
        &self,
        s: &str,
        q: &str,
        k: usize,
    ) -> Result<Vec<SessionDigest>, StoreError> {
        self.inner.search_digests(s, q, k).await
    }
    async fn facts(&self, s: &str, p: &str) -> Result<Vec<Fact>, StoreError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(StoreError::Io("the facts went away".into()));
        }
        self.inner.facts(s, p).await
    }
    async fn fact_history(&self, s: &str, k: &str) -> Result<Vec<Fact>, StoreError> {
        self.inner.fact_history(s, k).await
    }
    async fn put_fact(&self, f: Fact) -> Result<(), StoreError> {
        self.inner.put_fact(f).await
    }
    async fn forget_fact(&self, s: &str, k: &str, at: Timestamp) -> Result<bool, StoreError> {
        self.inner.forget_fact(s, k, at).await
    }
    async fn purge_facts(&self, s: &str) -> Result<usize, StoreError> {
        self.inner.purge_facts(s).await
    }
    async fn search_facts(&self, s: &str, q: &str, k: usize) -> Result<Vec<Fact>, StoreError> {
        self.inner.search_facts(s, q, k).await
    }
    async fn scopes(&self) -> Result<Vec<String>, StoreError> {
        self.inner.scopes().await
    }
    async fn artifact(&self, id: &ArtifactId) -> Result<Vec<u8>, StoreError> {
        self.inner.artifact(id).await
    }
    async fn put_artifact(&self, c: Vec<u8>) -> Result<ArtifactId, StoreError> {
        self.inner.put_artifact(c).await
    }
    async fn sessions(&self) -> Result<Vec<SessionId>, StoreError> {
        self.inner.sessions().await
    }
}

/// A classifier double: hands out queued answers in order and records what it was asked.
#[derive(Default)]
struct Jev {
    answers: Mutex<VecDeque<Classification>>,
    conversations: Mutex<Vec<Vec<(String, String)>>>,
}

#[async_trait::async_trait]
impl TurnClassifier for Jev {
    async fn classify(&self, req: &ClassifyRequest<'_>) -> Result<Classification, ClassifyError> {
        self.conversations
            .lock()
            .unwrap()
            .push(req.conversation.to_vec());
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .ok_or(ClassifyError::Unavailable("nothing queued".into()))
    }
}

fn says(pairs: &[(&str, u16)]) -> Classification {
    Classification::new(
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), Permille::new(*v).unwrap()))
            .collect(),
    )
    .unwrap()
}

/// A flow whose one action offers `tool` once `role` (stored under `key`) is known.
fn needing(id: &str, tool: &str, role: &str, key: &str) -> FlowDef {
    serde_json::from_value(json!({
        "id": id, "version": 1, "description": format!("Everything about {id}."),
        "roles": {role: key},
        "required_roles": [role],
        "actions": [{
            "name": "act", "component": tool, "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": [role]}
        }],
        "fast_path": [], "reply_template": null
    }))
    .unwrap()
}

/// weather offers `echo`, travel offers `other`; both need the city.
fn weather() -> FlowDef {
    needing("weather", "echo", "city", "user.city")
}
fn travel() -> FlowDef {
    needing("travel", "other", "city", "user.city")
}

fn set(flows: Vec<FlowDef>) -> Arc<FlowSet> {
    Arc::new(FlowSet::new(flows).unwrap())
}

/// One conversation over several turns, with an engine built per turn from the set given.
struct Chat {
    store: Arc<FlakyFacts>,
    jev: Arc<Jev>,
    seen: Seen,
    queued: Arc<Mutex<VecDeque<(&'static str, serde_json::Value)>>>,
    flows: Arc<FlowSet>,
    sid: SessionId,
}

impl Chat {
    fn new(flows: Arc<FlowSet>) -> Self {
        Self {
            store: Arc::new(FlakyFacts {
                inner: Arc::new(InMemoryStore::new()),
                fail: AtomicBool::new(false),
            }),
            jev: Arc::default(),
            seen: Arc::default(),
            queued: Arc::default(),
            flows,
            sid: SessionId("pause".into()),
        }
    }

    /// Runs one turn, Jev answering `answer`, and returns every emitter call of it.
    async fn turn(&self, text: &str, answer: Classification) -> Vec<(Vec<String>, Vec<String>)> {
        self.jev.answers.lock().unwrap().push_back(answer);
        let before = self.seen.lock().unwrap().len();
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(Probe {
            seen: self.seen.clone(),
            queued: self.queued.clone(),
        }));
        b.set_memory(self.store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        b.add_tool(Arc::new(other_tool()));
        let cfg = EngineConfig {
            flows: Some(self.flows.clone()),
            flow_classifier: Some(self.jev.clone() as Arc<dyn TurnClassifier>),
            ..EngineConfig::default()
        };
        Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)))
            .run_turn(Incoming {
                session: self.sid.clone(),
                text: text.into(),
            })
            .await
            .unwrap();
        self.seen.lock().unwrap()[before..].to_vec()
    }

    async fn events(&self) -> Vec<Event> {
        self.store.load(&self.sid).await.unwrap()
    }

    async fn decisions(&self) -> Vec<(Option<String>, FlowWhy)> {
        self.events()
            .await
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::FlowDecided { on, why, .. } => Some((on, why)),
                _ => None,
            })
            .collect()
    }

    async fn paused(&self) -> Option<Pause> {
        fold(&self.events().await).paused
    }

    async fn know_city(&self) {
        self.store
            .put_fact(Fact {
                key: "user.city".into(),
                value: json!("Oslo"),
                confidence: 1.0,
                last_validated: Timestamp(1),
                prov: Provenance::Constant,
                valid_from: Timestamp(1),
                ..Default::default()
            })
            .await
            .unwrap();
    }

    async fn replays(&self) {
        let recorded = self.events().await;
        let opts = ReplayOptions {
            flows: Some(self.flows.clone()),
            ..ReplayOptions::default()
        };
        let replayed = replay_with(self.sid.clone(), &recorded, opts)
            .await
            .unwrap();
        diff(&recorded, &replayed.events).unwrap();
    }
}

/// The nudge line in one emitter call's guidance, if any.
fn nudge(call: &(Vec<String>, Vec<String>)) -> Option<String> {
    call.1
        .iter()
        .flat_map(|g| g.lines())
        .find(|l| l.starts_with("The customer was in the middle of"))
        .map(str::to_string)
}

fn mentions(call: &(Vec<String>, Vec<String>), text: &str) -> bool {
    call.1.iter().any(|g| g.contains(text))
}

const GENERAL: &[(&str, u16)] = &[("general", 1000)];
const WEATHER: &[(&str, u16)] = &[("weather", 1000)];
const TRAVEL: &[(&str, u16)] = &[("travel", 1000)];

#[tokio::test]
async fn a_side_question_pauses_the_flow_and_naming_it_brings_it_back() {
    let chat = Chat::new(set(vec![weather(), travel()]));
    let calls = chat.turn("weather?", says(WEATHER)).await;
    assert_eq!(nudge(&calls[0]), None);

    let calls = chat.turn("do you sell umbrellas?", says(GENERAL)).await;
    assert_eq!(
        nudge(&calls[0]).as_deref(),
        Some(
            "The customer was in the middle of weather, which still needs: city. Do not ask for \
             these here. After answering, unless they said they do not want to go on, ask whether \
             they want to continue with it, as one short yes-or-no question."
        )
    );
    assert!(
        mentions(&calls[0], "Besides general questions"),
        "{calls:?}"
    );
    assert_eq!(
        chat.paused().await,
        Some(Pause {
            flow: "weather".into(),
            since: 2
        })
    );

    let calls = chat.turn("yes, back to the weather", says(WEATHER)).await;
    assert_eq!(nudge(&calls[0]), None, "{calls:?}");
    assert!(
        mentions(&calls[0], "Flow weather: still needed"),
        "{calls:?}"
    );
    assert_eq!(chat.paused().await, None, "the flow is on again");
    assert_eq!(
        chat.decisions().await,
        [
            (Some("weather".into()), FlowWhy::Switched),
            (None, FlowWhy::Interrupted),
            (Some("weather".into()), FlowWhy::Switched),
        ]
    );
    chat.replays().await;
}

#[tokio::test]
async fn the_pause_is_offered_once_and_holds_through_side_questions_then_runs_out() {
    let flows = set(vec![weather(), travel()]);
    let chat = Chat::new(flows.clone());
    chat.turn("weather?", says(WEATHER)).await;
    let second = chat.turn("do you sell umbrellas?", says(GENERAL)).await;
    assert!(nudge(&second[0]).is_some(), "offered on turn 2: {second:?}");
    let third = chat.turn("and raincoats?", says(GENERAL)).await;
    assert_eq!(nudge(&third[0]), None, "offered once: {third:?}");
    let fourth = chat
        .turn("hmm", says(&[("general", 500), ("travel", 500)]))
        .await;
    assert_eq!(nudge(&fourth[0]), None, "{fourth:?}");
    let state = fold(&chat.events().await);
    assert_eq!(
        state.live_pause(&flows, 4).map(|p| p.flow.as_str()),
        Some("weather"),
        "turn 4, the last"
    );
    assert_eq!(state.live_pause(&flows, 5), None, "run out on turn 5");
    let fifth = chat.turn("and boots?", says(GENERAL)).await;
    assert_eq!(nudge(&fifth[0]), None, "{fifth:?}");
    chat.turn("the weather, then", says(WEATHER)).await;
    assert_eq!(
        chat.decisions().await,
        [
            (Some("weather".into()), FlowWhy::Switched),
            (None, FlowWhy::Interrupted),
            (None, FlowWhy::Unchanged),
            (None, FlowWhy::KeptLowConfidence),
            (None, FlowWhy::Unchanged),
            (Some("weather".into()), FlowWhy::Switched),
        ]
    );
    chat.replays().await;
}

#[tokio::test]
async fn an_edge_into_the_paused_flow_clears_the_pause_in_the_same_turn() {
    // hop needs nothing, offers `other`, and hands off to weather once it ran.
    let hop: FlowDef = serde_json::from_value(json!({
        "id": "hop", "version": 1, "description": "Hopping.",
        "roles": {}, "required_roles": [],
        "actions": [{
            "name": "go", "component": "other", "reads": [], "writes": [],
            "write_scope": "conversation", "args": {}, "when": {"when": "always"},
            "then": [{"to": "weather"}]
        }],
        "fast_path": [], "reply_template": null
    }))
    .unwrap();
    let chat = Chat::new(set(vec![weather(), hop]));
    chat.turn("weather?", says(WEATHER)).await;
    chat.queued.lock().unwrap().push_back(("other", json!({})));
    let calls = chat.turn("hop!", says(&[("hop", 1000)])).await;
    assert!(
        nudge(&calls[0]).is_some_and(|n| n.contains("middle of weather")),
        "another flow carries the nudge: {calls:?}"
    );
    let last = calls.last().unwrap();
    assert_eq!(nudge(last), None, "{calls:?}");
    assert!(mentions(last, "Flow weather: still needed"), "{calls:?}");
    assert_eq!(chat.paused().await, None);
    assert_eq!(
        chat.decisions().await,
        [
            (Some("weather".into()), FlowWhy::Switched),
            (Some("hop".into()), FlowWhy::Interrupted),
            (Some("weather".into()), FlowWhy::HandedOff),
        ]
    );
    chat.replays().await;
}

#[tokio::test]
async fn returning_while_another_flow_waits_swaps_the_pause() {
    let chat = Chat::new(set(vec![weather(), travel()]));
    chat.turn("weather?", says(WEATHER)).await;
    let second = chat.turn("a train?", says(TRAVEL)).await;
    assert!(
        nudge(&second[0]).is_some_and(|n| n.contains("middle of weather")),
        "{second:?}"
    );
    let third = chat.turn("no, the weather", says(WEATHER)).await;
    assert!(
        nudge(&third[0]).is_some_and(|n| n.contains("middle of travel")),
        "{third:?}"
    );
    assert_eq!(
        chat.paused().await,
        Some(Pause {
            flow: "travel".into(),
            since: 3
        })
    );
    assert_eq!(
        chat.decisions().await,
        [
            (Some("weather".into()), FlowWhy::Switched),
            (Some("travel".into()), FlowWhy::Interrupted),
            (Some("weather".into()), FlowWhy::Interrupted),
        ]
    );
}

#[tokio::test]
async fn the_rest_flow_is_never_paused_and_carries_the_nudge() {
    let triage = needing("triage", "other", "email", "customer.email");
    let flows = Arc::new(
        FlowSet::new(vec![weather(), triage])
            .unwrap()
            .with_rest(Some("triage".into())),
    );
    let chat = Chat::new(flows);
    let first = chat.turn("weather?", says(WEATHER)).await;
    assert_eq!(nudge(&first[0]), None, "{first:?}");
    assert_eq!(chat.paused().await, None, "leaving a waiting rest flow");
    let second = chat.turn("do you sell umbrellas?", says(GENERAL)).await;
    assert!(
        mentions(&second[0], "Flow triage: still needed"),
        "{second:?}"
    );
    assert!(
        nudge(&second[0]).is_some_and(|n| n.contains("middle of weather")),
        "{second:?}"
    );
    assert_eq!(
        chat.decisions().await,
        [
            (Some("weather".into()), FlowWhy::Switched),
            (Some("triage".into()), FlowWhy::Interrupted),
        ]
    );
    chat.replays().await;
}

#[tokio::test]
async fn a_closing_ends_a_waiting_flow_with_nothing_paused() {
    let chat = Chat::new(set(vec![weather(), travel()]));
    chat.turn("weather?", says(WEATHER)).await;
    let calls = chat
        .turn(
            "never mind, bye",
            says(&[("closing", 900), ("weather", 100)]),
        )
        .await;
    assert_eq!(nudge(&calls[0]), None, "{calls:?}");
    assert_eq!(chat.paused().await, None);
    assert_eq!(chat.decisions().await[1], (None, FlowWhy::Ended));
}

#[tokio::test]
async fn the_nudge_offers_again_once_on_the_turn_the_paused_flow_gets_what_it_needs() {
    let chat = Chat::new(set(vec![weather(), travel()]));
    chat.turn("weather?", says(WEATHER)).await;
    chat.turn("do you sell umbrellas?", says(GENERAL)).await;
    chat.queued.lock().unwrap().push_back((
        "remember_fact",
        json!({"key": "user.city", "value": "Oslo"}),
    ));
    let calls = chat.turn("thanks, I'm in Oslo", says(GENERAL)).await;
    assert_eq!(nudge(&calls[0]), None, "{calls:?}");
    assert_eq!(
        nudge(calls.last().unwrap()).as_deref(),
        Some(
            "The customer was in the middle of weather, which now has what it needs. After \
             answering, ask whether they want to go ahead with it now, as one short yes-or-no \
             question."
        ),
        "{calls:?}"
    );
    let next = chat.turn("and boots?", says(GENERAL)).await;
    assert_eq!(nudge(&next[0]), None, "offered once: {next:?}");
    chat.replays().await;
}

#[tokio::test]
async fn a_paused_flow_complete_before_the_turn_is_not_offered_again() {
    let chat = Chat::new(set(vec![weather(), travel()]));
    chat.turn("weather?", says(WEATHER)).await;
    chat.turn("do you sell umbrellas?", says(GENERAL)).await;
    chat.know_city().await;
    let calls = chat.turn("thanks", says(GENERAL)).await;
    assert_eq!(nudge(&calls[0]), None, "{calls:?}");
}

#[tokio::test]
async fn a_paused_flow_taken_out_of_the_set_is_no_pause() {
    let mut chat = Chat::new(set(vec![weather(), travel()]));
    chat.turn("weather?", says(WEATHER)).await;
    chat.turn("do you sell umbrellas?", says(GENERAL)).await;
    chat.flows = set(vec![
        travel(),
        needing("hiking", "echo", "city", "user.city"),
    ]);
    let calls = chat.turn("and raincoats?", says(GENERAL)).await;
    assert_eq!(nudge(&calls[0]), None, "{calls:?}");
}

#[tokio::test]
async fn an_unknown_waiting_keeps_the_flow_only_where_it_matters() {
    let chat = Chat::new(set(vec![weather(), travel()]));
    chat.turn("weather?", says(WEATHER)).await;
    chat.store.fail.store(true, Ordering::SeqCst);
    // Waiting, general interrupts; not waiting, it ends: the store cannot say which, so weather stays.
    chat.turn("do you sell umbrellas?", says(GENERAL)).await;
    // Waiting or not, weather again changes nothing.
    chat.turn("and tomorrow?", says(WEATHER)).await;
    let events = chat.events().await;
    let decided: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::FlowDecided {
                on,
                why,
                probabilities,
            } => Some((on.clone(), *why, probabilities.len())),
            _ => None,
        })
        .collect();
    assert_eq!(
        decided,
        [
            (Some("weather".into()), FlowWhy::Switched, 1),
            (Some("weather".into()), FlowWhy::KeptOnError, 1),
            (Some("weather".into()), FlowWhy::Unchanged, 1),
        ],
        "the answer is recorded even when the flow is kept"
    );
}

#[tokio::test]
async fn jev_sees_the_end_of_a_long_line() {
    let chat = Chat::new(set(vec![weather(), travel()]));
    let long = format!("{}TAIL", "x".repeat(400));
    chat.turn(&long, says(WEATHER)).await;
    chat.turn("ok", says(WEATHER)).await;
    let seen = chat.jev.conversations.lock().unwrap()[1].clone();
    assert_eq!(seen[0].0, "customer");
    assert_eq!(seen[0].1.chars().count(), 300);
    assert!(seen[0].1.ends_with("xTAIL"), "{:?}", seen[0].1);
}
