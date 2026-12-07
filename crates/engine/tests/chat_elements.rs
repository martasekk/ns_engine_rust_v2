#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Chat-elements plan: the elements the engine offers under a reply, and what an answer does.
//! CE-2a: confirm / cancel on a staged action.

use nscore::chat::{Answer, Choice, Element, ElementId, Given, Labels, Purpose, Shape};
use nscore::flow::{FlowDef, FlowSet, FlowWhy};
use nscore::*;
use nsengine::replay::{diff, replay_with, ReplayOptions};
use nsengine::router::{Route, RouteInput, Router};
use nsengine::script::*;
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};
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

/// An irreversible tool, so a proposal of it is staged behind a confirmation.
struct WipeTool {
    spec: ActionSpec,
    /// Whether it describes what it would do when staged. A replay's tool doubles do not, so a
    /// recording to replay is made without it.
    describes: bool,
}

impl WipeTool {
    fn new() -> Self {
        Self {
            spec: ActionSpec {
                name: "wipe".into(),
                description: "wipe the database".into(),
                args_schema: serde_json::json!({"type": "object", "properties": {}}),
                side_effect: SideEffect::Irreversible,
                residual_policy: Default::default(),
                dedupe_tag: None,
            },
            describes: true,
        }
    }

    fn undescribed() -> Self {
        Self {
            describes: false,
            ..Self::new()
        }
    }
}

#[async_trait::async_trait]
impl Tool for WipeTool {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }
    async fn call(&self, _a: &serde_json::Value, _c: &ToolCtx) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput {
            summary: "wiped".into(),
            artifact: None,
            trust: Trust::System,
        })
    }
    async fn stage(&self, _a: &serde_json::Value, _c: &ToolCtx) -> Option<StagedEffect> {
        self.describes.then(|| StagedEffect {
            description: "would delete 3 rows".into(),
        })
    }
}

fn wipe() -> Proposal {
    Proposal {
        rationale: "wipe".into(),
        action: "wipe".into(),
        args: serde_json::json!({}),
    }
}

fn confirm_pending() -> Proposal {
    Proposal {
        rationale: "the user said yes".into(),
        action: "confirm_pending".into(),
        args: serde_json::json!({}),
    }
}

/// An engine over `store` whose emitter proposes `proposals` in order, then answers with the trace.
fn engine(cfg: EngineConfig, proposals: Vec<Proposal>, store: &Arc<InMemoryStore>) -> Engine {
    engine_with(cfg, proposals, store, WipeTool::new())
}

fn engine_with(
    cfg: EngineConfig,
    proposals: Vec<Proposal>,
    store: &Arc<InMemoryStore>,
    wipe: WipeTool,
) -> Engine {
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(ScriptedEmitter::new(proposals)));
    b.set_memory(store.clone());
    b.set_channel(Box::new(NullChannel));
    b.set_consolidator(Box::new(NoopConsolidator));
    b.add_tool(Arc::new(wipe));
    b.add_tool(Arc::new(EchoTool::new()));
    Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)))
}

fn on() -> EngineConfig {
    EngineConfig {
        chat_elements: true,
        ..EngineConfig::default()
    }
}

fn czech() -> Labels {
    Labels {
        confirm: "Potvrdit".into(),
        cancel: "Zrušit".into(),
        ..Labels::default()
    }
}

/// A press of `choice` on element `element`, sent with `text` as the channel's readable form.
fn press(sid: &SessionId, element: &str, choice: &str, text: &str) -> Incoming {
    Incoming {
        answer: Some(Answer {
            element: ElementId(element.into()),
            given: Given::Choice(choice.into()),
        }),
        ..Incoming::text(sid.clone(), text.into())
    }
}

fn kind_name(k: &EventKind) -> &'static str {
    match k {
        EventKind::UserSaid { .. } => "UserSaid",
        EventKind::Proposed { .. } => "Proposed",
        EventKind::Rejected { .. } => "Rejected",
        EventKind::ToolCalled { .. } => "ToolCalled",
        EventKind::ToolReturned { .. } => "ToolReturned",
        EventKind::PendingConfirmation { .. } => "PendingConfirmation",
        EventKind::Confirmed { .. } => "Confirmed",
        EventKind::Corrected { .. } => "Corrected",
        EventKind::Settled { .. } => "Settled",
        EventKind::Said { .. } => "Said",
        EventKind::Replied { .. } => "Replied",
        EventKind::ReplyFailed { .. } => "ReplyFailed",
        EventKind::ReplyFlagged { .. } => "ReplyFlagged",
        EventKind::ReplyEchoed { .. } => "ReplyEchoed",
        EventKind::ReplyCited { .. } => "ReplyCited",
        EventKind::Summarized { .. } => "Summarized",
        EventKind::ModelCall { .. } => "ModelCall",
        EventKind::Graded { .. } => "Graded",
        EventKind::FlowDecided { .. } => "FlowDecided",
        EventKind::Offered { .. } => "Offered",
        EventKind::Answered { .. } => "Answered",
    }
}

/// The kinds of one turn's events, leaving out the bookkeeping ones.
fn kinds_of(events: &[Event], turn: u32) -> Vec<&'static str> {
    events
        .iter()
        .filter(|e| e.turn == turn)
        .map(|e| kind_name(&e.kind))
        .filter(|k| {
            !matches!(
                *k,
                "ModelCall" | "ReplyFlagged" | "ReplyEchoed" | "ReplyCited"
            )
        })
        .collect()
}

fn of_turn(events: &[Event], turn: u32) -> Vec<&Event> {
    events.iter().filter(|e| e.turn == turn).collect()
}

/// Turn 1 of every test here: "wipe it", staged behind a confirmation.
async fn staged(cfg: EngineConfig, store: &Arc<InMemoryStore>, sid: &SessionId) -> chat::Reply {
    engine(cfg, vec![wipe()], store)
        .run_turn_full(Incoming::text(sid.clone(), "wipe it".into()))
        .await
        .unwrap()
}

fn ran_wipe(events: &[Event]) -> bool {
    events
        .iter()
        .any(|e| matches!(&e.kind, EventKind::ToolCalled { action, .. } if action == "wipe"))
}

#[tokio::test]
async fn a_staged_action_offers_confirm_and_cancel_in_the_companys_words() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("offer".into());
    let reply = staged(
        EngineConfig {
            labels: czech(),
            ..on()
        },
        &store,
        &sid,
    )
    .await;
    assert!(reply.text.contains("would delete 3 rows"), "{}", reply.text);
    assert_eq!(
        reply.elements,
        vec![Element {
            id: ElementId("1-1".into()),
            shape: Shape::Choices {
                options: vec![
                    Choice {
                        id: "confirm".into(),
                        label: "Potvrdit".into(),
                    },
                    Choice {
                        id: "cancel".into(),
                        label: "Zrušit".into(),
                    },
                ],
            },
        }]
    );

    // A channel that draws only text shows the pair unnumbered (owner, 4 Dec 2026), so it never
    // invites the bare "1" that does not confirm.
    assert!(
        reply
            .fallback_text(&czech())
            .ends_with("\nPotvrdit / Zrušit"),
        "{}",
        reply.fallback_text(&czech())
    );

    let events = store.load(&sid).await.unwrap();
    let pending = events
        .iter()
        .find(|e| matches!(e.kind, EventKind::PendingConfirmation { .. }))
        .unwrap()
        .id;
    let n = events.len();
    assert_eq!(kind_name(&events[n - 1].kind), "Replied");
    match &events[n - 2].kind {
        EventKind::Offered { offers } => {
            assert_eq!(offers.len(), 1);
            assert_eq!(offers[0].element, reply.elements[0]);
            assert_eq!(offers[0].purpose, Purpose::Confirm { pending });
        }
        other => panic!("Offered goes just before Replied, got {other:?}"),
    }
    assert!(!ran_wipe(&events));
}

#[tokio::test]
async fn a_confirm_press_runs_the_staged_action_with_no_emitter_call_for_it() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("confirm".into());
    staged(on(), &store, &sid).await;
    // The channel's text is not what the log keeps: the engine composes it from its own offer.
    let reply = engine(on(), vec![], &store)
        .run_turn_full(press(&sid, "1-1", "confirm", "whatever the client sent"))
        .await
        .unwrap();
    assert!(reply.text.contains("wiped"), "{}", reply.text);
    assert!(reply.elements.is_empty(), "nothing is pending any more");

    let events = store.load(&sid).await.unwrap();
    // No `Proposed` before the tool ran: the emitter was first asked after it, for the reply.
    assert_eq!(
        kinds_of(&events, 2),
        vec![
            "UserSaid",
            "Answered",
            "Confirmed",
            "ToolCalled",
            "ToolReturned",
            "Proposed",
            "Settled",
            "Replied"
        ]
    );
    let turn2 = of_turn(&events, 2);
    assert!(matches!(&turn2[0].kind, EventKind::UserSaid { text } if text == "Confirm (wipe)"));
    let pending = events
        .iter()
        .find(|e| matches!(e.kind, EventKind::PendingConfirmation { .. }))
        .unwrap()
        .id;
    assert!(matches!(turn2[2].kind, EventKind::Confirmed { pending: p } if p == pending));
    assert!(EventLog::from_events(sid, events).verify_chain().is_ok());
}

/// The press and a typed "yes" the model turns into `confirm_pending` do the same thing: the only
/// difference in the turn is the `Answered` where the typed path has its `Proposed`.
#[tokio::test]
async fn a_confirm_press_is_the_typed_yes_without_the_proposal() {
    let typed_store = Arc::new(InMemoryStore::new());
    let pressed_store = Arc::new(InMemoryStore::new());
    let sid = SessionId("same".into());

    staged(EngineConfig::default(), &typed_store, &sid).await;
    engine(
        EngineConfig::default(),
        vec![confirm_pending()],
        &typed_store,
    )
    .run_turn(Incoming::text(sid.clone(), "yes".into()))
    .await
    .unwrap();
    staged(on(), &pressed_store, &sid).await;
    engine(on(), vec![], &pressed_store)
        .run_turn(press(&sid, "1-1", "confirm", "Confirm"))
        .await
        .unwrap();

    let typed = typed_store.load(&sid).await.unwrap();
    let pressed = pressed_store.load(&sid).await.unwrap();
    let mut expected = kinds_of(&typed, 2);
    assert_eq!(expected[1], "Proposed", "{expected:?}");
    expected[1] = "Answered";
    assert_eq!(kinds_of(&pressed, 2), expected);
    let call = |events: &[Event]| {
        events
            .iter()
            .find_map(|e| match &e.kind {
                EventKind::ToolCalled { action, args } if e.turn == 2 => {
                    Some((action.clone(), args.clone()))
                }
                _ => None,
            })
            .unwrap()
    };
    assert_eq!(call(&typed), call(&pressed));
}

#[tokio::test]
async fn a_cancel_press_cannot_confirm_even_when_the_model_proposes_it() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("cancel".into());
    staged(on(), &store, &sid).await;
    engine(on(), vec![confirm_pending()], &store)
        .run_turn(press(&sid, "1-1", "cancel", "Cancel"))
        .await
        .unwrap();

    let events = store.load(&sid).await.unwrap();
    let turn2 = of_turn(&events, 2);
    assert!(matches!(&turn2[0].kind, EventKind::UserSaid { text } if text == "Cancel (wipe)"));
    assert!(matches!(
        &turn2[1].kind,
        EventKind::Answered { typed: None, .. }
    ));
    assert!(!events
        .iter()
        .any(|e| matches!(e.kind, EventKind::Confirmed { .. })));
    assert!(!ran_wipe(&events));
    assert!(turn2.iter().any(|e| matches!(
        &e.kind,
        EventKind::Rejected { reason: RejectReason::IllegalAction { action }, .. }
            if action == "confirm_pending"
    )));
}

#[tokio::test]
async fn a_confirm_press_one_turn_late_is_plain_text() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("late".into());
    staged(on(), &store, &sid).await;
    let between = engine(on(), vec![], &store)
        .run_turn_full(Incoming::text(sid.clone(), "hm, what time is it?".into()))
        .await
        .unwrap();
    assert!(between.elements.is_empty(), "the offer is not repeated");
    engine(on(), vec![], &store)
        .run_turn(press(&sid, "1-1", "confirm", "Confirm"))
        .await
        .unwrap();

    let events = store.load(&sid).await.unwrap();
    let turn3 = of_turn(&events, 3);
    assert!(matches!(&turn3[0].kind, EventKind::UserSaid { text } if text == "Confirm"));
    assert!(!events.iter().any(|e| matches!(
        e.kind,
        EventKind::Answered { .. } | EventKind::Confirmed { .. }
    )));
    assert!(!ran_wipe(&events));
}

/// A bare number never confirms an irreversible action: a web user sees buttons without numbers.
#[tokio::test]
async fn a_typed_one_after_the_offer_is_text() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("typed".into());
    staged(on(), &store, &sid).await;
    engine(on(), vec![], &store)
        .run_turn(Incoming::text(sid.clone(), "1".into()))
        .await
        .unwrap();

    let events = store.load(&sid).await.unwrap();
    assert!(matches!(&of_turn(&events, 2)[0].kind, EventKind::UserSaid { text } if text == "1"));
    assert!(!events.iter().any(|e| matches!(
        e.kind,
        EventKind::Answered { .. } | EventKind::Confirmed { .. }
    )));
    assert!(!ran_wipe(&events));
}

#[tokio::test]
async fn an_answer_naming_an_unknown_element_or_option_is_text() {
    for (element, choice) in [("9-9", "confirm"), ("1-1", "delete_everything")] {
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId("forged".into());
        staged(on(), &store, &sid).await;
        engine(on(), vec![], &store)
            .run_turn(press(&sid, element, choice, "Confirm"))
            .await
            .unwrap();
        let events = store.load(&sid).await.unwrap();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, EventKind::Answered { .. })),
            "{element} {choice}"
        );
        assert!(!ran_wipe(&events), "{element} {choice}");
    }
}

#[tokio::test]
async fn with_elements_off_nothing_is_offered_and_an_answer_is_text() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("off".into());
    let reply = staged(EngineConfig::default(), &store, &sid).await;
    assert!(reply.elements.is_empty());
    engine(EngineConfig::default(), vec![], &store)
        .run_turn(press(&sid, "1-1", "confirm", "Confirm please"))
        .await
        .unwrap();

    let events = store.load(&sid).await.unwrap();
    assert!(!events.iter().any(|e| matches!(
        e.kind,
        EventKind::Offered { .. } | EventKind::Answered { .. } | EventKind::Confirmed { .. }
    )));
    assert!(
        matches!(&of_turn(&events, 2)[0].kind, EventKind::UserSaid { text } if text == "Confirm please")
    );
    assert!(!ran_wipe(&events));
}

#[tokio::test]
async fn a_recorded_confirm_press_replays_with_no_divergence() {
    for labels in [Labels::default(), czech()] {
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId("replay".into());
        let cfg = || EngineConfig {
            labels: labels.clone(),
            ..on()
        };
        engine_with(cfg(), vec![wipe()], &store, WipeTool::undescribed())
            .run_turn(Incoming::text(sid.clone(), "wipe it".into()))
            .await
            .unwrap();
        engine_with(cfg(), vec![], &store, WipeTool::undescribed())
            .run_turn(press(&sid, "1-1", "confirm", &labels.confirm))
            .await
            .unwrap();
        let recorded = store.load(&sid).await.unwrap();
        let replayed = replay_with(
            sid.clone(),
            &recorded,
            ReplayOptions {
                labels: labels.clone(),
                // Without the spec the double would not be irreversible, and nothing would be staged.
                known_specs: vec![WipeTool::new().spec],
                ..ReplayOptions::default()
            },
        )
        .await
        .unwrap();
        assert!(
            diff(&recorded, &replayed.events).is_ok(),
            "{:?}",
            diff(&recorded, &replayed.events)
        );
        assert!(ran_wipe(&replayed.events));
    }
}

/// What the router was told on each turn.
#[derive(Default)]
struct SeenRouter(Mutex<Vec<bool>>);

impl Router for SeenRouter {
    fn route(&self, input: &RouteInput<'_>) -> Route {
        self.0.lock().unwrap().push(input.pending_confirmation);
        Route {
            tier: Tier::Task,
            cues: vec![],
            tools: None,
        }
    }
}

/// A press is routed as the typed "yes" is: with the confirmation still pending, so a router that
/// keys on it sends the whole legal set.
#[tokio::test]
async fn the_router_sees_the_confirmation_pending_on_a_press() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("route".into());
    let router = Arc::new(SeenRouter::default());
    let cfg = || EngineConfig {
        router: Some(router.clone()),
        ..on()
    };
    staged(cfg(), &store, &sid).await;
    engine(cfg(), vec![], &store)
        .run_turn(press(&sid, "1-1", "confirm", "Confirm"))
        .await
        .unwrap();
    assert_eq!(*router.0.lock().unwrap(), vec![false, true]);
    assert!(ran_wipe(&store.load(&sid).await.unwrap()));
}

/// Fails the first call (so the bot stays general) and panics on any later one.
#[derive(Default)]
struct OnceThenNever(Mutex<u32>);

#[async_trait::async_trait]
impl TurnClassifier for OnceThenNever {
    async fn classify(
        &self,
        _req: &ClassifyRequest<'_>,
    ) -> Result<router::Classification, ClassifyError> {
        let mut calls = self.0.lock().unwrap();
        *calls += 1;
        assert_eq!(*calls, 1, "the classifier was asked about a press");
        Err(ClassifyError::Unavailable("first turn".into()))
    }
}

fn city_flow(id: &str) -> FlowDef {
    serde_json::from_value(serde_json::json!({
        "id": id, "version": 1, "description": format!("Everything about {id}."),
        "roles": {"city": "user.city"},
        "required_roles": ["city"],
        "actions": [{
            "name": "say", "component": "echo", "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": ["city"]}
        }],
        "fast_path": [], "reply_template": null
    }))
    .unwrap()
}

/// With a set of flows, a press asks the classifier nothing, as a typed "yes" to a pending
/// confirmation does (classifier-router D3): the flow decision is `kept_waiting`.
#[tokio::test]
async fn a_press_asks_the_flow_classifier_nothing() {
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("flows".into());
    let cfg = || EngineConfig {
        flows: Some(Arc::new(
            FlowSet::new(vec![city_flow("weather"), city_flow("travel")]).unwrap(),
        )),
        flow_classifier: Some(Arc::new(OnceThenNever::default())),
        ..on()
    };
    let reply = staged(cfg(), &store, &sid).await;
    assert_eq!(reply.elements.len(), 1);
    engine(cfg(), vec![], &store)
        .run_turn(press(&sid, "1-1", "confirm", "Confirm"))
        .await
        .unwrap();

    let events = store.load(&sid).await.unwrap();
    assert!(of_turn(&events, 2).iter().any(|e| matches!(
        &e.kind,
        EventKind::FlowDecided {
            why: FlowWhy::KeptWaiting,
            ..
        }
    )));
    assert!(ran_wipe(&events));
}

// ------------------------------------------------------------------ CE-2b: continue and not now

/// A classifier double that hands out queued answers and counts its calls.
#[derive(Default)]
struct Jev {
    answers: Mutex<std::collections::VecDeque<router::Classification>>,
    calls: Mutex<u32>,
}

#[async_trait::async_trait]
impl TurnClassifier for Jev {
    async fn classify(
        &self,
        _req: &ClassifyRequest<'_>,
    ) -> Result<router::Classification, ClassifyError> {
        *self.calls.lock().unwrap() += 1;
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .ok_or(ClassifyError::Unavailable("nothing queued".into()))
    }
}

fn says(top: &str) -> router::Classification {
    router::Classification::new(
        [("general", 50), ("weather", 50), ("travel", 50)]
            .into_iter()
            .map(|(k, v)| {
                (
                    k.to_string(),
                    Permille::new(if k == top { 900 } else { v }).unwrap(),
                )
            })
            .collect(),
    )
    .unwrap()
}

/// What the router was asked to route, by message.
#[derive(Default)]
struct Routed(Mutex<Vec<String>>);

impl Router for Routed {
    fn route(&self, input: &RouteInput<'_>) -> Route {
        self.0.lock().unwrap().push(input.user_text.to_string());
        Route {
            tier: Tier::Chat,
            cues: vec![],
            tools: None,
        }
    }
}

/// weather and travel, each waiting for the city until it is known.
fn weather_and_travel() -> Arc<FlowSet> {
    Arc::new(FlowSet::new(vec![city_flow("weather"), city_flow("travel")]).unwrap())
}

/// One conversation over a set of two flows, with an engine built per turn.
struct Paused {
    store: Arc<InMemoryStore>,
    jev: Arc<Jev>,
    router: Arc<Routed>,
    flows: Arc<FlowSet>,
    sid: SessionId,
    elements: bool,
    labels: Labels,
}

impl Paused {
    fn new(elements: bool) -> Self {
        Self {
            store: Arc::new(InMemoryStore::new()),
            jev: Arc::default(),
            router: Arc::default(),
            flows: weather_and_travel(),
            sid: SessionId("paused".into()),
            elements,
            labels: Labels::default(),
        }
    }

    /// Weather on and waiting for the city (turn 1), then a side question Jev reads as `second`
    /// (turn 2), which interrupts it.
    async fn interrupted_by(elements: bool, second: &str) -> (Self, chat::Reply) {
        let chat = Self::new(elements);
        chat.typed("what is the weather like?", Some("weather"))
            .await;
        let reply = chat.typed("and what about trips?", Some(second)).await;
        (chat, reply)
    }

    async fn turn(&self, incoming: Incoming, jev: Option<&str>) -> chat::Reply {
        if let Some(top) = jev {
            self.jev.answers.lock().unwrap().push_back(says(top));
        }
        let cfg = EngineConfig {
            flows: Some(self.flows.clone()),
            flow_classifier: Some(self.jev.clone() as Arc<dyn TurnClassifier>),
            router: Some(self.router.clone() as Arc<dyn Router>),
            chat_elements: self.elements,
            labels: self.labels.clone(),
            ..EngineConfig::default()
        };
        engine(cfg, vec![], &self.store)
            .run_turn_full(incoming)
            .await
            .unwrap()
    }

    /// `turn`, the emitter a `Script` that plays nothing: the reply and the guidance lines each
    /// emitter call of the turn saw.
    async fn turn_seen(&self, incoming: Incoming, jev: Option<&str>) -> (chat::Reply, Vec<String>) {
        if let Some(top) = jev {
            self.jev.answers.lock().unwrap().push_back(says(top));
        }
        let seen: Seen = Arc::default();
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(Script {
            steps: Mutex::new(Default::default()),
            seen: seen.clone(),
        }));
        b.set_memory(self.store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        let cfg = EngineConfig {
            flows: Some(self.flows.clone()),
            flow_classifier: Some(self.jev.clone() as Arc<dyn TurnClassifier>),
            router: Some(self.router.clone() as Arc<dyn Router>),
            chat_elements: self.elements,
            ..EngineConfig::default()
        };
        let reply = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)))
            .run_turn_full(incoming)
            .await
            .unwrap();
        let lines = seen
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(_, guidance)| guidance.clone())
            .collect();
        (reply, lines)
    }

    async fn typed(&self, text: &str, jev: Option<&str>) -> chat::Reply {
        self.turn(Incoming::text(self.sid.clone(), text.into()), jev)
            .await
    }

    async fn pressed(&self, element: &str, choice: &str, text: &str) -> chat::Reply {
        self.turn(press(&self.sid, element, choice, text), None)
            .await
    }

    async fn events(&self) -> Vec<Event> {
        self.store.load(&self.sid).await.unwrap()
    }

    async fn decision(&self, turn: u32) -> (Option<String>, FlowWhy) {
        self.events()
            .await
            .into_iter()
            .filter(|e| e.turn == turn)
            .find_map(|e| match e.kind {
                EventKind::FlowDecided { on, why, .. } => Some((on, why)),
                _ => None,
            })
            .unwrap()
    }

    async fn paused(&self) -> Option<nscore::flow::Pause> {
        nsengine::state::fold(&self.events().await).paused
    }

    fn jev_calls(&self) -> u32 {
        *self.jev.calls.lock().unwrap()
    }

    /// One more turn that asks the classifier, then a replay of the whole conversation: a decided
    /// press must not take a recorded answer out of turn from a later turn that really asked.
    async fn asks_again_and_replays(&self) {
        let before = self.jev_calls();
        self.typed("and what is the weather like?", Some("general"))
            .await;
        assert_eq!(self.jev_calls(), before + 1);
        self.replays().await;
    }

    async fn replays(&self) {
        let recorded = self.events().await;
        let replayed = replay_with(
            self.sid.clone(),
            &recorded,
            ReplayOptions {
                flows: Some(self.flows.clone()),
                ..ReplayOptions::default()
            },
        )
        .await
        .unwrap();
        assert!(
            diff(&recorded, &replayed.events).is_ok(),
            "{:?}",
            diff(&recorded, &replayed.events)
        );
    }
}

fn resume_pair(id: &str) -> Element {
    Element {
        id: ElementId(id.into()),
        shape: Shape::Choices {
            options: vec![
                Choice {
                    id: "continue".into(),
                    label: "Continue".into(),
                },
                Choice {
                    id: "not_now".into(),
                    label: "Not now".into(),
                },
            ],
        },
    }
}

#[tokio::test]
async fn the_turn_that_pauses_a_flow_offers_continue_and_not_now() {
    let (chat, reply) = Paused::interrupted_by(true, "general").await;
    assert_eq!(chat.decision(2).await, (None, FlowWhy::Interrupted));
    assert_eq!(reply.elements, vec![resume_pair("2-1")]);
    // A numbered choice on a text channel, so a typed "1" can answer it.
    assert!(reply
        .fallback_text(&Labels::default())
        .ends_with("\n1. Continue\n2. Not now"));
    let events = chat.events().await;
    assert!(events.iter().any(|e| matches!(
        &e.kind,
        EventKind::Offered { offers } if offers[0].purpose == Purpose::Resume { flow: "weather".into() }
    )));
}

#[tokio::test]
async fn continue_puts_the_paused_flow_back_without_asking_the_classifier() {
    let (chat, _) = Paused::interrupted_by(true, "general").await;
    assert_eq!(chat.jev_calls(), 2);
    let routed_before = chat.router.0.lock().unwrap().len();
    let reply = chat.pressed("2-1", "continue", "Continue").await;

    assert_eq!(
        chat.jev_calls(),
        2,
        "the classifier was asked about a press"
    );
    assert_eq!(
        chat.decision(3).await,
        (Some("weather".into()), FlowWhy::Answered)
    );
    assert_eq!(chat.paused().await, None, "the pause is over");
    assert!(
        reply.elements.is_empty(),
        "nothing is offered back any more"
    );
    // Routed `Task` in the engine: the router was not asked to read the label.
    assert_eq!(chat.router.0.lock().unwrap().len(), routed_before);
    let events = chat.events().await;
    let turn3 = of_turn(&events, 3);
    assert!(matches!(&turn3[0].kind, EventKind::UserSaid { text } if text == "Continue (weather)"));
    assert!(matches!(
        &turn3[1].kind,
        EventKind::Answered { typed: None, .. }
    ));
    chat.asks_again_and_replays().await;
}

/// Continue while another flow waits leaves that one as the classifier's return would: interrupted,
/// and paused in its turn, unoffered: the turn put a flow back on, so no resume pair goes out.
#[tokio::test]
async fn continue_while_another_flow_waits_swaps_the_pause() {
    let (chat, _) = Paused::interrupted_by(true, "travel").await;
    assert_eq!(
        chat.decision(2).await,
        (Some("travel".into()), FlowWhy::Interrupted)
    );
    let reply = chat.pressed("2-1", "continue", "Continue").await;

    assert_eq!(chat.jev_calls(), 2);
    assert_eq!(
        chat.decision(3).await,
        (Some("weather".into()), FlowWhy::Interrupted)
    );
    assert_eq!(
        chat.paused().await,
        Some(nscore::flow::Pause {
            flow: "travel".into(),
            since: 3
        })
    );
    assert!(reply.elements.is_empty());
    chat.asks_again_and_replays().await;
}

/// A form flow A and a city flow B: A on with its form `1-1`, a side question Jev reads as B
/// (turn 2, which pauses A and offers it back as `2-1`).
async fn form_paused_for_a_waiting_flow() -> Paused {
    let chat = Paused {
        flows: Arc::new(FlowSet::new(vec![form_flow("travel"), city_flow("weather")]).unwrap()),
        ..Paused::new(true)
    };
    chat.typed("I want to book a trip", Some("travel")).await;
    let side = chat.typed("and the weather?", Some("weather")).await;
    assert_eq!(side.elements, vec![resume_pair("2-1")]);
    chat
}

fn is_form(reply: &chat::Reply, id: &str) -> bool {
    matches!(
        &reply.elements[..],
        [Element { id: got, shape: Shape::Form { .. } }] if got.0 == id
    )
}

#[tokio::test]
async fn continue_while_another_waits_shows_the_resumed_flows_form_and_no_second_pair() {
    let chat = form_paused_for_a_waiting_flow().await;
    let (reply, lines) = chat
        .turn_seen(press(&chat.sid, "2-1", "continue", "Continue"), None)
        .await;

    assert_eq!(
        chat.decision(3).await,
        (Some("travel".into()), FlowWhy::Interrupted)
    );
    assert_eq!(
        chat.paused().await,
        Some(nscore::flow::Pause {
            flow: "weather".into(),
            since: 3
        })
    );
    assert!(is_form(&reply, "3-1"), "{:?}", reply.elements);
    assert!(
        !lines.iter().any(|l| l.contains("was in the middle of")),
        "{lines:?}"
    );
    let (typed, _) = chat
        .turn_seen(
            Incoming::text(chat.sid.clone(), "and the order?".into()),
            Some("travel"),
        )
        .await;
    assert!(typed.elements.is_empty(), "{:?}", typed.elements);
    chat.replays().await;
}

#[tokio::test]
async fn a_form_answered_for_a_paused_flow_while_another_waits_offers_nothing_back() {
    let chat = form_paused_for_a_waiting_flow().await;
    let reply = chat
        .turn(
            form_answer(
                &chat.sid,
                "1-1",
                &[("order", "ZR-1001"), ("email", "jana@example.com")],
            ),
            None,
        )
        .await;

    assert_eq!(
        chat.decision(3).await,
        (Some("travel".into()), FlowWhy::Interrupted)
    );
    assert_eq!(
        chat.paused().await,
        Some(nscore::flow::Pause {
            flow: "weather".into(),
            since: 3
        })
    );
    assert!(
        !reply
            .elements
            .iter()
            .any(|e| matches!(e.shape, Shape::Choices { .. })),
        "{:?}",
        reply.elements
    );
    let events = chat.events().await;
    assert_eq!(remembered(&events, 3), ["order.number", "customer.email"]);
    chat.replays().await;
}

#[tokio::test]
async fn not_now_keeps_what_is_on_asks_nothing_and_offers_nothing_again() {
    let (chat, _) = Paused::interrupted_by(true, "general").await;
    let reply = chat.pressed("2-1", "not_now", "Not now").await;

    assert_eq!(chat.jev_calls(), 2);
    assert_eq!(chat.decision(3).await, (None, FlowWhy::Answered));
    assert_eq!(
        chat.paused().await,
        Some(nscore::flow::Pause {
            flow: "weather".into(),
            since: 2
        }),
        "the pause runs out as it would have"
    );
    assert!(reply.elements.is_empty(), "the nudge does not come again");
    let events = chat.events().await;
    assert!(
        matches!(&of_turn(&events, 3)[0].kind, EventKind::UserSaid { text } if text == "Not now (weather)")
    );
    chat.asks_again_and_replays().await;
}

/// A typed option number answers the one numbered choice live, and the raw text is kept for replay.
#[tokio::test]
async fn a_typed_number_answers_the_live_choice() {
    for (typed, choice, on, label) in [
        ("1", "continue", Some("weather"), "Continue (weather)"),
        (" 2. ", "not_now", None, "Not now (weather)"),
    ] {
        let (chat, _) = Paused::interrupted_by(true, "general").await;
        chat.typed(typed, None).await;
        assert_eq!(chat.jev_calls(), 2, "{typed:?}");
        assert_eq!(
            chat.decision(3).await,
            (on.map(String::from), FlowWhy::Answered),
            "{typed:?}"
        );
        let events = chat.events().await;
        let turn3 = of_turn(&events, 3);
        assert!(matches!(&turn3[0].kind, EventKind::UserSaid { text } if text == label));
        match &turn3[1].kind {
            EventKind::Answered { answer, typed: raw } => {
                assert_eq!(answer.given, Given::Choice(choice.into()));
                assert_eq!(raw.as_deref(), Some(typed));
            }
            other => panic!("{typed:?}: expected Answered, got {other:?}"),
        }
        chat.asks_again_and_replays().await;
    }
}

/// What a press is recorded as: the company's label and, in brackets, the flow or action it answers
/// (its id with `_` as a space), never the client's text.
#[tokio::test]
async fn a_press_is_recorded_with_the_flow_or_action_it_answers() {
    let labels = Labels {
        resume: "Pokračovat".into(),
        not_now: "Teď ne".into(),
        ..czech()
    };
    let user_said = |events: &[Event], turn: u32| match &of_turn(events, turn)[0].kind {
        EventKind::UserSaid { text } => text.clone(),
        other => panic!("expected UserSaid, got {other:?}"),
    };

    // Continue and Not now, for a flow whose id has an underscore.
    for (choice, want) in [
        ("continue", "Pokračovat (order status)"),
        ("not_now", "Teď ne (order status)"),
    ] {
        let chat = Paused {
            flows: Arc::new(
                FlowSet::new(vec![city_flow("order_status"), city_flow("returns")]).unwrap(),
            ),
            labels: labels.clone(),
            ..Paused::new(true)
        };
        let says_of = |top: &str| {
            router::Classification::new(
                [("general", 50), ("order_status", 50), ("returns", 50)]
                    .into_iter()
                    .map(|(k, v)| {
                        (
                            k.to_string(),
                            Permille::new(if k == top { 900 } else { v }).unwrap(),
                        )
                    })
                    .collect(),
            )
            .unwrap()
        };
        chat.jev
            .answers
            .lock()
            .unwrap()
            .push_back(says_of("order_status"));
        chat.typed("where is my order?", None).await;
        chat.jev
            .answers
            .lock()
            .unwrap()
            .push_back(says_of("general"));
        let side = chat.typed("how do returns work?", None).await;
        assert_eq!(side.elements.len(), 1, "the pause is offered back");
        chat.pressed("2-1", choice, "whatever the client sent")
            .await;
        assert_eq!(user_said(&chat.events().await, 3), want);
    }

    // Confirm and Cancel, for the staged action.
    for (choice, want) in [("confirm", "Potvrdit (wipe)"), ("cancel", "Zrušit (wipe)")] {
        let store = Arc::new(InMemoryStore::new());
        let sid = SessionId("czech press".into());
        let cfg = || EngineConfig {
            labels: czech(),
            ..on()
        };
        staged(cfg(), &store, &sid).await;
        engine(cfg(), vec![], &store)
            .run_turn(press(&sid, "1-1", choice, "whatever the client sent"))
            .await
            .unwrap();
        assert_eq!(user_said(&store.load(&sid).await.unwrap(), 2), want);
    }
}

/// Only a whole message that is a number in range counts; anything else is text for the classifier.
#[tokio::test]
async fn other_typed_text_after_the_offer_is_text() {
    for typed in ["3", "0", "1 please", "yes"] {
        let (chat, _) = Paused::interrupted_by(true, "general").await;
        chat.typed(typed, Some("general")).await;
        assert_eq!(chat.jev_calls(), 3, "{typed:?}: the classifier reads text");
        let events = chat.events().await;
        assert!(
            !events
                .iter()
                .any(|e| matches!(e.kind, EventKind::Answered { .. })),
            "{typed:?}"
        );
    }
}

#[tokio::test]
async fn a_continue_press_one_turn_late_is_text() {
    let (chat, _) = Paused::interrupted_by(true, "general").await;
    chat.typed("never mind", Some("general")).await;
    chat.turn(
        press(&chat.sid, "2-1", "continue", "Continue"),
        Some("general"),
    )
    .await;
    assert_eq!(chat.jev_calls(), 4, "turn 4 was read as text");
    assert!(!chat
        .events()
        .await
        .iter()
        .any(|e| matches!(e.kind, EventKind::Answered { .. })));
}

#[tokio::test]
async fn with_elements_off_a_pause_offers_nothing_and_a_typed_one_is_text() {
    let (chat, reply) = Paused::interrupted_by(false, "general").await;
    assert!(reply.elements.is_empty());
    chat.typed("1", Some("general")).await;
    assert_eq!(chat.jev_calls(), 3);
    assert!(!chat.events().await.iter().any(|e| matches!(
        e.kind,
        EventKind::Offered { .. } | EventKind::Answered { .. }
    )));
}

// ------------------------------------------------------------------ CE-2c: forms and choices

/// A returns flow: the order number and email have inputs, the name has none (asked for in
/// conversation). `echo` is unlocked by the order number and email.
fn form_flow(id: &str) -> FlowDef {
    serde_json::from_value(serde_json::json!({
        "id": id, "version": 1, "description": format!("Everything about {id}."),
        "roles": {"order": "order.number", "email": "customer.email", "name": "customer.name"},
        "required_roles": ["order", "email", "name"],
        "actions": [{
            "name": "look", "component": "echo", "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": ["order", "email"]}
        }],
        "fast_path": [], "reply_template": null,
        "inputs": {
            "order": {"label": "Order number", "input": {"type": "text"}},
            "email": {"label": "Email", "input": {"type": "email"}}
        }
    }))
    .unwrap()
}

fn reasons() -> Vec<Choice> {
    [
        ("damaged", "Damaged"),
        ("wrong_item", "Wrong item"),
        ("other", "Something else"),
    ]
    .into_iter()
    .map(|(id, label)| Choice {
        id: id.into(),
        label: label.into(),
    })
    .collect()
}

/// One detail, a choice of reason.
fn choice_flow() -> FlowDef {
    serde_json::from_value(serde_json::json!({
        "id": "why", "version": 1, "description": "Why it goes back.",
        "roles": {"reason": "return.reason"},
        "required_roles": ["reason"],
        "actions": [{
            "name": "look", "component": "echo", "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": ["reason"]}
        }],
        "fast_path": [], "reply_template": null,
        "inputs": {"reason": {"label": "Reason", "input": {"type": "choice", "options": reasons()}}}
    }))
    .unwrap()
}

/// What each emitter call of a turn saw: the legal action names and the guidance lines.
type Seen = Arc<Mutex<Vec<(Vec<String>, Vec<String>)>>>;

/// Plays `steps`, one per emitter call, then answers "ok". Records what each call saw.
struct Script {
    steps: Mutex<std::collections::VecDeque<(String, serde_json::Value)>>,
    seen: Seen,
}

impl Script {
    fn next(&self, ctx: &EmitterContext, legal: &LegalActionSet) -> Emission {
        let names = legal.actions.iter().map(|a| a.name.clone()).collect();
        self.seen
            .lock()
            .unwrap()
            .push((names, ctx.guidance.clone()));
        match self.steps.lock().unwrap().pop_front() {
            Some((action, args)) => Emission {
                proposal: Proposal {
                    rationale: String::new(),
                    action,
                    args,
                },
                answer: None,
                say: None,
            },
            None => Emission {
                proposal: Proposal {
                    rationale: String::new(),
                    action: "respond_directly".into(),
                    args: serde_json::json!({}),
                },
                answer: Some("ok".into()),
                say: None,
            },
        }
    }
}

#[async_trait::async_trait]
impl Emitter for Script {
    async fn propose(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        Ok(self.next(&ctx, legal).proposal)
    }
    async fn propose_or_answer(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Emission, EmitError> {
        Ok(self.next(&ctx, legal))
    }
}

/// One conversation with a single flow (no set), chat elements on, the keyword router, and
/// unground values refused (`remember_residual = never`), with an engine built per turn.
struct Form {
    store: Arc<InMemoryStore>,
    sid: SessionId,
    flow: Arc<FlowDef>,
    labels: Labels,
}

impl Form {
    fn new(flow: FlowDef) -> Self {
        Self {
            store: Arc::new(InMemoryStore::new()),
            sid: SessionId("form".into()),
            flow: Arc::new(flow),
            labels: Labels::default(),
        }
    }

    /// One turn, the emitter playing `steps`. The reply, and what each emitter call saw.
    async fn turn(
        &self,
        incoming: Incoming,
        steps: &[(&str, serde_json::Value)],
    ) -> (chat::Reply, Vec<(Vec<String>, Vec<String>)>) {
        let seen: Seen = Arc::default();
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(Script {
            steps: Mutex::new(
                steps
                    .iter()
                    .map(|(a, v)| (a.to_string(), v.clone()))
                    .collect(),
            ),
            seen: seen.clone(),
        }));
        b.set_memory(self.store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        let cfg = EngineConfig {
            flow: Some(self.flow.clone()),
            router: Some(Arc::new(nsengine::router::KeywordRouter::default())),
            remember_residual: nsengine::turn::RememberResidual::Never,
            labels: self.labels.clone(),
            ..on()
        };
        let reply = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)))
            .run_turn_full(incoming)
            .await
            .unwrap();
        let seen = seen.lock().unwrap().clone();
        (reply, seen)
    }

    async fn typed(&self, text: &str) -> chat::Reply {
        self.turn(Incoming::text(self.sid.clone(), text.into()), &[])
            .await
            .0
    }

    fn filled(&self, element: &str, values: &[(&str, &str)]) -> Incoming {
        form_answer(&self.sid, element, values)
    }

    async fn events(&self) -> Vec<Event> {
        self.store.load(&self.sid).await.unwrap()
    }

    async fn fact(&self, key: &str) -> Option<Fact> {
        let scope = (EngineConfig::default().scope_for)(&self.sid);
        self.store
            .facts(&scope, "")
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.key == key)
    }

    async fn replays(&self) {
        let recorded = self.events().await;
        let replayed = replay_with(
            self.sid.clone(),
            &recorded,
            ReplayOptions {
                flow: Some(self.flow.clone()),
                labels: self.labels.clone(),
                known_specs: vec![EchoTool::new().spec().clone()],
                ..ReplayOptions::default()
            },
        )
        .await
        .unwrap();
        assert!(
            diff(&recorded, &replayed.events).is_ok(),
            "{:?}",
            diff(&recorded, &replayed.events)
        );
    }
}

/// A form sent back for `element`, with the channel's readable text beside it.
fn form_answer(sid: &SessionId, element: &str, values: &[(&str, &str)]) -> Incoming {
    Incoming {
        answer: Some(Answer {
            element: ElementId(element.into()),
            given: Given::Form(
                values
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            ),
        }),
        ..Incoming::text(sid.clone(), "(form)".into())
    }
}

fn form_of(id: &str, fields: &[(&str, &str, chat::Input)]) -> Element {
    Element {
        id: ElementId(id.into()),
        shape: Shape::Form {
            fields: fields
                .iter()
                .map(|(role, label, input)| chat::Field {
                    role: role.to_string(),
                    label: label.to_string(),
                    input: input.clone(),
                })
                .collect(),
        },
    }
}

fn user_said(events: &[Event], turn: u32) -> String {
    of_turn(events, turn)
        .iter()
        .find_map(|e| match &e.kind {
            EventKind::UserSaid { text } => Some(text.clone()),
            _ => None,
        })
        .unwrap()
}

fn answered(events: &[Event]) -> bool {
    events
        .iter()
        .any(|e| matches!(e.kind, EventKind::Answered { .. }))
}

fn remembered(events: &[Event], turn: u32) -> Vec<String> {
    of_turn(events, turn)
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::ToolCalled { action, args } if action == "remember_fact" => args
                .iter()
                .find(|(k, _)| k == "key")
                .and_then(|(_, v)| v.value.as_str().map(String::from)),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_flow_waiting_for_two_details_offers_one_form_without_the_conversational_one() {
    let chat = Form::new(form_flow("returns"));
    let reply = chat.typed("I want to send something back").await;
    assert_eq!(
        reply.elements,
        vec![form_of(
            "1-1",
            &[
                ("order", "Order number", chat::Input::Text),
                ("email", "Email", chat::Input::Email)
            ]
        )]
    );
    assert!(chat.events().await.iter().any(|e| matches!(
        &e.kind,
        EventKind::Offered { offers } if offers[0].purpose == Purpose::Details { flow: "returns".into() }
    )));
    // Nothing changed, so nothing is offered again.
    let again = chat.typed("hmm").await;
    assert!(again.elements.is_empty(), "{:?}", again.elements);
}

/// The form fills the details itself: grounded in the composed message at full confidence under
/// `remember_residual = never`, no model extraction, and the action they unlock is legal on the
/// very first emitter call, under the keyword router.
#[tokio::test]
async fn a_full_valid_form_fills_the_details_and_unlocks_the_action_at_once() {
    let chat = Form::new(form_flow("returns"));
    chat.typed("I want to send something back").await;
    let (reply, seen) = chat
        .turn(
            chat.filled(
                "1-1",
                &[("order", "ZR-1001"), ("email", " jana@example.com ")],
            ),
            &[("echo", serde_json::json!({"text": "look"}))],
        )
        .await;

    assert!(seen[0].0.contains(&"echo".to_string()), "{:?}", seen[0].0);
    let events = chat.events().await;
    let said = user_said(&events, 2);
    assert_eq!(said, "Order number: ZR-1001, Email: jana@example.com");
    assert_eq!(remembered(&events, 2), ["order.number", "customer.email"]);
    assert!(of_turn(&events, 2)
        .iter()
        .any(|e| matches!(&e.kind, EventKind::ToolCalled { action, .. } if action == "echo")));
    assert!(!of_turn(&events, 2)
        .iter()
        .any(|e| matches!(e.kind, EventKind::Rejected { .. })));
    // A single flow decides nothing.
    assert!(!events
        .iter()
        .any(|e| matches!(e.kind, EventKind::FlowDecided { .. })));
    for (key, value) in [
        ("order.number", "ZR-1001"),
        ("customer.email", "jana@example.com"),
    ] {
        let fact = chat.fact(key).await.unwrap();
        assert_eq!(fact.value, serde_json::json!(value));
        assert_eq!(fact.confidence, 1.0);
        assert_eq!(fact.trust, Trust::User);
        match fact.prov {
            Provenance::UserInput { turn, start, end } => {
                assert_eq!(turn, 2);
                assert_eq!(&said[start as usize..end as usize], value);
            }
            other => panic!("{key}: {other:?}"),
        }
    }
    // The name has no input, so nothing more is offered.
    assert!(reply.elements.is_empty());
    chat.replays().await;
}

#[tokio::test]
async fn one_detail_given_in_text_offers_the_form_again_with_one_field() {
    let chat = Form::new(form_flow("returns"));
    chat.typed("I want to send something back").await;
    let (reply, _) = chat
        .turn(
            Incoming::text(chat.sid.clone(), "it is order ZR-1001".into()),
            &[(
                "remember_fact",
                serde_json::json!({"key": "order.number", "value": "ZR-1001"}),
            )],
        )
        .await;
    assert_eq!(
        reply.elements,
        vec![form_of("2-1", &[("email", "Email", chat::Input::Email)])]
    );
    // The first form is replaced: answering it now is text.
    chat.turn(chat.filled("1-1", &[("email", "jana@example.com")]), &[])
        .await;
    let events = chat.events().await;
    assert!(!answered(&events));
    assert!(chat.fact("customer.email").await.is_none());
}

/// CE-4's live check, finding 1: a page greys a form once a later reply carries any element, so
/// a waiting flow's form is shown again, under a new id, once another element was shown since it,
/// even though the details it asks for did not change. The old form is replaced: answering it is
/// text.
#[tokio::test]
async fn the_form_is_shown_again_after_another_element_was_shown_since() {
    let chat = Form::new(form_flow("returns"));
    let (first, _) = chat
        .turn(
            Incoming::text(
                chat.sid.clone(),
                "I'm Jana and I want to send something back".into(),
            ),
            &[(
                "remember_fact",
                serde_json::json!({"key": "customer.name", "value": "Jana"}),
            )],
        )
        .await;
    let form = |id: &str| {
        form_of(
            id,
            &[
                ("order", "Order number", chat::Input::Text),
                ("email", "Email", chat::Input::Email),
            ],
        )
    };
    assert_eq!(first.elements, vec![form("1-1")]);
    assert!(chat.fact("customer.name").await.is_some());

    let (staged, _) = chat
        .turn(
            Incoming::text(chat.sid.clone(), "please forget everything".into()),
            &[("forget_all", serde_json::json!({}))],
        )
        .await;
    assert_eq!(staged.elements.len(), 1, "{:?}", staged.elements);
    assert_eq!(staged.elements[0].id, ElementId("2-1".into()));
    assert!(matches!(staged.elements[0].shape, Shape::Choices { .. }));

    let (cancelled, _) = chat
        .turn(press(&chat.sid, "2-1", "cancel", "Cancel"), &[])
        .await;
    assert_eq!(cancelled.elements, vec![form("3-1")]);
    // Shown once more; the next turn with nothing new shows nothing.
    let quiet = chat.typed("hmm").await;
    assert!(quiet.elements.is_empty(), "{:?}", quiet.elements);

    chat.turn(chat.filled("1-1", &[("order", "ZR-1001")]), &[])
        .await;
    let events = chat.events().await;
    assert!(!events
        .iter()
        .any(|e| e.turn == 5 && matches!(e.kind, EventKind::Answered { .. })));
    assert!(chat.fact("order.number").await.is_none());
    chat.replays().await;
}

#[tokio::test]
async fn an_invalid_value_is_not_stored_and_the_note_says_so() {
    let chat = Form::new(form_flow("returns"));
    chat.typed("I want to send something back").await;
    let (reply, seen) = chat
        .turn(
            chat.filled("1-1", &[("order", "ZR-1001"), ("email", "not an email")]),
            &[],
        )
        .await;
    assert!(chat.fact("order.number").await.is_some());
    assert!(chat.fact("customer.email").await.is_none());
    assert!(
        seen[0]
            .1
            .iter()
            .any(|g| g
                .contains("Email was not valid (it is not an email address); ask for it again.")),
        "{:?}",
        seen[0].1
    );
    assert_eq!(
        user_said(&chat.events().await, 2),
        "Order number: ZR-1001, Email: not an email"
    );
    assert_eq!(
        reply.elements,
        vec![form_of("2-1", &[("email", "Email", chat::Input::Email)])]
    );
}

/// A form naming a key its offer did not ask for, or a detail with no input, is refused whole: it
/// is the channel's text, and nothing is written.
#[tokio::test]
async fn a_form_naming_anything_else_writes_nothing() {
    for values in [
        vec![("order", "ZR-1001"), ("admin.password", "hunter2")],
        vec![("name", "Jana")],
        vec![("order", "  ")],
    ] {
        let chat = Form::new(form_flow("returns"));
        chat.typed("I want to send something back").await;
        chat.turn(chat.filled("1-1", &values), &[]).await;
        let events = chat.events().await;
        assert!(!answered(&events), "{values:?}");
        assert_eq!(user_said(&events, 2), "(form)", "{values:?}");
        assert!(remembered(&events, 2).is_empty(), "{values:?}");
    }
}

#[tokio::test]
async fn a_single_choice_detail_is_offered_as_a_choice_and_stores_the_id() {
    let chat = Form::new(choice_flow());
    let reply = chat.typed("I want to send something back").await;
    assert_eq!(
        reply.elements,
        vec![Element {
            id: ElementId("1-1".into()),
            shape: Shape::Choices { options: reasons() }
        }]
    );
    chat.turn(press(&chat.sid, "1-1", "wrong_item", "Wrong item"), &[])
        .await;
    let events = chat.events().await;
    assert_eq!(user_said(&events, 2), "Wrong item");
    let fact = chat.fact("return.reason").await.unwrap();
    assert_eq!(fact.value, serde_json::json!("wrong_item"));
    assert_eq!(fact.confidence, 1.0);
    assert_eq!(
        fact.prov,
        Provenance::Transform {
            func: "choice".into(),
            inputs: vec![Provenance::UserInput {
                turn: 2,
                start: 0,
                end: 10
            }]
        }
    );
    chat.replays().await;
}

#[tokio::test]
async fn a_typed_number_answers_the_choice_and_other_text_does_not() {
    let chat = Form::new(choice_flow());
    chat.typed("I want to send something back").await;
    chat.typed("2").await;
    assert_eq!(
        chat.fact("return.reason").await.unwrap().value,
        serde_json::json!("wrong_item")
    );
    chat.replays().await;

    let chat = Form::new(choice_flow());
    chat.typed("I want to send something back").await;
    chat.typed("2 kusy").await;
    assert!(!answered(&chat.events().await));
    assert!(chat.fact("return.reason").await.is_none());
}

/// The model storing a choice detail stores what a press would: the id, derived from the label the
/// customer typed. A value that is no option is refused as malformed.
#[tokio::test]
async fn the_models_choice_value_is_checked_like_a_press() {
    let chat = Form::new(choice_flow());
    chat.typed("I want to send something back").await;
    chat.turn(
        Incoming::text(chat.sid.clone(), "they sent the wrong item".into()),
        &[(
            "remember_fact",
            serde_json::json!({"key": "return.reason", "value": "wrong item"}),
        )],
    )
    .await;
    let fact = chat.fact("return.reason").await.unwrap();
    assert_eq!(fact.value, serde_json::json!("wrong_item"));
    assert!(
        matches!(&fact.prov, Provenance::Transform { func, inputs } if func == "choice"
            && matches!(inputs[..], [Provenance::UserInput { turn: 2, .. }])),
        "{:?}",
        fact.prov
    );

    let chat = Form::new(choice_flow());
    chat.typed("I want to send something back").await;
    chat.turn(
        Incoming::text(chat.sid.clone(), "it is broken".into()),
        &[(
            "remember_fact",
            serde_json::json!({"key": "return.reason", "value": "broken"}),
        )],
    )
    .await;
    assert!(chat.fact("return.reason").await.is_none());
    assert!(of_turn(&chat.events().await, 2).iter().any(|e| matches!(
        &e.kind,
        EventKind::Rejected {
            reason: RejectReason::Malformed { .. },
            ..
        }
    )));
}

/// With a company's own labels and a single flow, the recording replays with no divergence.
#[tokio::test]
async fn a_form_conversation_with_its_own_labels_replays() {
    let mut chat = Form::new(form_flow("returns"));
    chat.labels = czech();
    chat.typed("Chci něco vrátit").await;
    chat.turn(
        chat.filled(
            "1-1",
            &[("order", "ZR-1001"), ("email", "jana@example.com")],
        ),
        &[],
    )
    .await;
    chat.replays().await;
}

/// A form stays answerable after a side question paused its flow: the answer puts the flow back
/// on, as Continue does, without asking the classifier.
#[tokio::test]
async fn a_form_answered_after_a_side_question_resumes_its_flow() {
    let chat = Paused {
        flows: Arc::new(FlowSet::new(vec![city_flow("weather"), form_flow("travel")]).unwrap()),
        ..Paused::new(true)
    };
    let first = chat.typed("I want to book a trip", Some("travel")).await;
    assert!(matches!(
        &first.elements[..],
        [Element {
            shape: Shape::Form { .. },
            ..
        }]
    ));
    let side = chat.typed("and the weather?", Some("general")).await;
    assert_eq!(chat.decision(2).await, (None, FlowWhy::Interrupted));
    assert_eq!(
        side.elements,
        vec![resume_pair("2-1")],
        "Resume before Details"
    );

    chat.turn(
        form_answer(
            &chat.sid,
            "1-1",
            &[("order", "ZR-1001"), ("email", "jana@example.com")],
        ),
        None,
    )
    .await;
    assert_eq!(chat.jev_calls(), 2, "the classifier was asked about a form");
    assert_eq!(
        chat.decision(3).await,
        (Some("travel".into()), FlowWhy::Answered)
    );
    assert_eq!(chat.paused().await, None);
    let events = chat.events().await;
    assert_eq!(remembered(&events, 3), ["order.number", "customer.email"]);
    chat.asks_again_and_replays().await;
}

/// The note asks the model for the id; stored as the id, it is still grounded in the label's words
/// the customer typed, so `remember_residual = never` takes it at full confidence.
#[tokio::test]
async fn the_models_choice_id_is_grounded_in_the_label_the_customer_typed() {
    let chat = Form::new(choice_flow());
    chat.typed("I want to send something back").await;
    chat.turn(
        Incoming::text(chat.sid.clone(), "They sent the WRONG item".into()),
        &[(
            "remember_fact",
            serde_json::json!({"key": "return.reason", "value": "wrong_item"}),
        )],
    )
    .await;
    let fact = chat.fact("return.reason").await.unwrap();
    assert_eq!(fact.value, serde_json::json!("wrong_item"));
    assert_eq!(fact.confidence, 1.0);
    assert_eq!(
        fact.prov,
        Provenance::Transform {
            func: "choice".into(),
            inputs: vec![Provenance::UserInput {
                turn: 2,
                start: 14,
                end: 24
            }]
        }
    );
}

/// A spelling variant of a detail's key is that detail: checked, and stored under its slot.
#[tokio::test]
async fn a_spelling_variant_of_a_detail_key_is_checked_and_stored_under_the_slot() {
    let chat = Form::new(form_flow("returns"));
    chat.typed("I want to send something back").await;
    chat.turn(
        Incoming::text(chat.sid.clone(), "my mail is jana at example".into()),
        &[(
            "remember_fact",
            serde_json::json!({"key": "customer_email", "value": "jana at example"}),
        )],
    )
    .await;
    assert!(chat.fact("customer_email").await.is_none());
    assert!(chat.fact("customer.email").await.is_none());
    assert!(of_turn(&chat.events().await, 2).iter().any(|e| matches!(
        &e.kind,
        EventKind::Rejected {
            reason: RejectReason::Malformed { .. },
            ..
        }
    )));

    chat.turn(
        Incoming::text(chat.sid.clone(), "it is jana@example.com".into()),
        &[(
            "remember_fact",
            serde_json::json!({"key": "customer_email", "value": "jana@example.com"}),
        )],
    )
    .await;
    assert_eq!(
        chat.fact("customer.email").await.unwrap().value,
        serde_json::json!("jana@example.com")
    );
}

/// The form line of a note (CE-4b, finding 4), if the guidance has one.
fn form_line(guidance: &[String]) -> Option<&String> {
    guidance
        .iter()
        .find(|l| l.contains("asked for these together"))
}

fn form_labels(element: &Element) -> Vec<String> {
    match &element.shape {
        Shape::Form { fields } => fields.iter().map(|f| f.label.clone()).collect(),
        other => panic!("not a form: {other:?}"),
    }
}

#[tokio::test]
async fn a_form_turn_tells_the_model_what_the_form_asks_for() {
    let chat = Form::new(form_flow("returns"));
    let (first, seen) = chat
        .turn(
            Incoming::text(chat.sid.clone(), "I want to send something back".into()),
            &[],
        )
        .await;
    assert!(is_form(&first, "1-1"), "{:?}", first.elements);
    let guidance = &seen.last().unwrap().1;
    let line = form_line(guidance).unwrap_or_else(|| panic!("no form line: {guidance:?}"));
    assert!(
        line.lines().any(|l| l
            == "Under this reply the customer is asked for these together: Order number, Email. \
                In this reply ask for them together in one short sentence, not one at a time."),
        "{line}"
    );

    let (quiet, seen) = chat
        .turn(Incoming::text(chat.sid.clone(), "hmm".into()), &[])
        .await;
    assert!(quiet.elements.is_empty(), "{:?}", quiet.elements);
    assert!(form_line(&seen.last().unwrap().1).is_none());
}

#[tokio::test]
async fn the_form_line_follows_a_detail_stored_in_the_turn() {
    let chat = Form::new(form_flow("returns"));
    let (reply, seen) = chat
        .turn(
            Incoming::text(chat.sid.clone(), "it is order ZR-1001".into()),
            &[(
                "remember_fact",
                serde_json::json!({"key": "order.number", "value": "ZR-1001"}),
            )],
        )
        .await;
    assert_eq!(reply.elements.len(), 1);
    let labels = form_labels(&reply.elements[0]);
    assert_eq!(labels, ["Email"]);
    let guidance = &seen.last().unwrap().1;
    let line = form_line(guidance).unwrap_or_else(|| panic!("no form line: {guidance:?}"));
    assert!(
        line.contains(&format!("together: {}.", labels.join(", "))),
        "{line}"
    );
}

#[tokio::test]
async fn a_single_choice_detail_and_a_switch_off_get_no_form_line() {
    let chat = Form::new(choice_flow());
    let (reply, seen) = chat
        .turn(
            Incoming::text(chat.sid.clone(), "I want to send something back".into()),
            &[],
        )
        .await;
    assert!(matches!(reply.elements[0].shape, Shape::Choices { .. }));
    assert!(form_line(&seen.last().unwrap().1).is_none());

    let off = Paused {
        flows: Arc::new(FlowSet::new(vec![form_flow("travel"), city_flow("weather")]).unwrap()),
        ..Paused::new(false)
    };
    let (reply, lines) = off
        .turn_seen(
            Incoming::text(off.sid.clone(), "I want to book a trip".into()),
            Some("travel"),
        )
        .await;
    assert!(reply.elements.is_empty());
    assert!(form_line(&lines).is_none(), "{lines:?}");
}

#[tokio::test]
async fn a_nudge_turn_has_no_form_line_and_a_continue_turn_names_the_resumed_form() {
    let chat = Paused {
        flows: Arc::new(FlowSet::new(vec![form_flow("travel"), city_flow("weather")]).unwrap()),
        ..Paused::new(true)
    };
    let (first, lines) = chat
        .turn_seen(
            Incoming::text(chat.sid.clone(), "I want to book a trip".into()),
            Some("travel"),
        )
        .await;
    assert!(is_form(&first, "1-1"), "{:?}", first.elements);
    assert!(form_line(&lines).is_some(), "{lines:?}");

    let (side, lines) = chat
        .turn_seen(
            Incoming::text(chat.sid.clone(), "and the weather?".into()),
            Some("weather"),
        )
        .await;
    assert_eq!(side.elements, vec![resume_pair("2-1")]);
    assert!(
        lines.iter().any(|l| l.contains("was in the middle of")),
        "{lines:?}"
    );
    assert!(form_line(&lines).is_none(), "{lines:?}");

    let (back, lines) = chat
        .turn_seen(press(&chat.sid, "2-1", "continue", "Continue"), None)
        .await;
    assert!(is_form(&back, "3-1"), "{:?}", back.elements);
    let line = form_line(&lines).unwrap_or_else(|| panic!("no form line: {lines:?}"));
    assert!(line.contains("together: Order number, Email."), "{line}");
    assert!(!lines.iter().any(|l| l.contains("was in the middle of")));
}
