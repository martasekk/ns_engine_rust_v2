//! The engine with a company's flows as a set (flow-switching plan, FS-3). With no flow on, the bot is
//! the company's general assistant: told what it can help with, and offered no tool that only a flow
//! names. A set of one flow behaves exactly as `EngineConfig::flow` does.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::flow::{FlowDef, FlowSet};
use nscore::*;
use nsengine::script::*;
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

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
type Seen = Arc<std::sync::Mutex<Vec<(Vec<String>, Vec<String>)>>>;

/// Records each emitter call. The first call proposes `first` (with `args`), every later one answers.
struct Probe {
    seen: Seen,
    first: Option<(&'static str, serde_json::Value)>,
    count: AtomicUsize,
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
        let (action, args) = match (&self.first, self.count.fetch_add(1, Ordering::SeqCst)) {
            (Some((action, args)), 0) => (*action, args.clone()),
            _ => ("respond_directly", serde_json::json!({})),
        };
        Ok(Proposal {
            rationale: "".into(),
            action: action.into(),
            args,
        })
    }
}

/// A registered tool no flow names, so the general bot keeps it.
struct OtherTool {
    spec: ActionSpec,
}

#[async_trait::async_trait]
impl Tool for OtherTool {
    fn spec(&self) -> &ActionSpec {
        &self.spec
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
    OtherTool {
        spec: ActionSpec {
            name: "other".into(),
            description: "another tool".into(),
            args_schema: serde_json::json!({"type": "object", "properties": {}}),
            side_effect: SideEffect::Pure,
            residual_policy: Default::default(),
            dedupe_tag: None,
        },
    }
}

/// A flow whose one action offers `echo` once `user.city` is known.
fn city_flow(id: &str, description: &str) -> FlowDef {
    serde_json::from_value(serde_json::json!({
        "id": id, "version": 1, "description": description,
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

/// Every emitter call of one turn, with `city_known` stored first and `first` proposed first.
async fn calls(
    cfg: EngineConfig,
    city_known: bool,
    first: Option<(&'static str, serde_json::Value)>,
) -> Vec<(Vec<String>, Vec<String>)> {
    let store = Arc::new(InMemoryStore::new());
    if city_known {
        store
            .put_fact(Fact {
                key: "user.city".into(),
                value: serde_json::json!("Oslo"),
                confidence: 1.0,
                last_validated: Timestamp(1),
                prov: Provenance::Constant,
                valid_from: Timestamp(1),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    let seen: Seen = Default::default();
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(Probe {
        seen: seen.clone(),
        first,
        count: AtomicUsize::new(0),
    }));
    b.set_memory(store);
    b.set_channel(Box::new(NullChannel));
    b.set_consolidator(Box::new(NoopConsolidator));
    b.add_tool(Arc::new(EchoTool::new()));
    b.add_tool(Arc::new(other_tool()));
    let e = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)));
    e.run_turn(Incoming {
        session: SessionId("flows".into()),
        text: "go".into(),
    })
    .await
    .unwrap();
    let out = seen.lock().unwrap().clone();
    out
}

fn with_set(flows: Vec<FlowDef>) -> EngineConfig {
    EngineConfig {
        flows: Some(Arc::new(FlowSet::new(flows).unwrap())),
        ..EngineConfig::default()
    }
}

fn two_flows() -> Vec<FlowDef> {
    vec![
        city_flow("weather", "The weather in a city."),
        city_flow("travel", "Trains to a city."),
    ]
}

#[tokio::test]
async fn with_no_flow_on_the_bot_is_general_and_says_what_it_can_help_with() {
    let seen = calls(with_set(two_flows()), true, None).await;
    let (names, guidance) = &seen[0];
    assert!(
        !names.contains(&"echo".to_string()),
        "a tool only a flow names waits for its flow, even with its detail known: {names:?}"
    );
    assert!(names.contains(&"other".to_string()), "{names:?}");
    assert!(names.contains(&"remember_fact".to_string()), "{names:?}");
    assert!(
        guidance[0].contains("weather: The weather in a city.")
            && guidance[0].contains("travel: Trains to a city."),
        "{guidance:?}"
    );
    assert!(
        !guidance.iter().any(|g| g.starts_with("Flow ")),
        "no flow's still-needed line while none is on: {guidance:?}"
    );
}

#[tokio::test]
async fn a_fact_written_by_the_general_bot_does_not_switch_a_flow_on() {
    let seen = calls(
        with_set(two_flows()),
        false,
        Some((
            "remember_fact",
            serde_json::json!({"key": "user.city", "value": "Prague"}),
        )),
    )
    .await;
    assert!(seen.len() >= 2, "{seen:?}");
    for (names, _) in &seen {
        assert!(!names.contains(&"echo".to_string()), "{names:?}");
    }
}

#[tokio::test]
async fn a_set_of_one_flow_behaves_as_that_flow_alone() {
    for city_known in [false, true] {
        let alone = calls(
            EngineConfig {
                flow: Some(Arc::new(city_flow("f", ""))),
                ..EngineConfig::default()
            },
            city_known,
            None,
        )
        .await;
        let in_set = calls(with_set(vec![city_flow("f", "")]), city_known, None).await;
        assert_eq!(alone, in_set, "city known: {city_known}");
    }
}

/// A recorded flow decision (FS-4) with one probability, so two can differ only there.
fn decision(on: Option<&str>, why: nscore::flow::FlowWhy, returns: u16) -> EventKind {
    EventKind::FlowDecided {
        on: on.map(str::to_string),
        why,
        probabilities: std::collections::BTreeMap::from([(
            "returns".to_string(),
            Permille::new(returns).unwrap(),
        )]),
    }
}

#[test]
fn the_flow_on_is_the_last_recorded_decision() {
    use nscore::flow::FlowWhy;
    use nsengine::state::fold;
    let mut log = EventLog::new(SessionId("s".into()));
    log.append(1, Timestamp(1), EventKind::UserSaid { text: "hi".into() });
    assert_eq!(fold(log.events()).active_flow, None);
    log.append(
        1,
        Timestamp(2),
        decision(Some("returns"), FlowWhy::Switched, 1000),
    );
    assert_eq!(fold(log.events()).active_flow.as_deref(), Some("returns"));
    log.append(
        2,
        Timestamp(3),
        decision(Some("returns"), FlowWhy::KeptLowConfidence, 400),
    );
    assert_eq!(fold(log.events()).active_flow.as_deref(), Some("returns"));
    log.append(3, Timestamp(4), decision(None, FlowWhy::Ended, 0));
    assert_eq!(fold(log.events()).active_flow, None);
}

#[test]
fn a_replay_compares_which_flow_was_on_and_why_but_not_the_probabilities() {
    use nscore::flow::FlowWhy;
    use nsengine::replay::normalize;
    let shape = |kind: EventKind| {
        let mut log = EventLog::new(SessionId("s".into()));
        log.append(1, Timestamp(1), kind);
        normalize(log.events())
    };
    let a = shape(decision(Some("returns"), FlowWhy::Switched, 950));
    assert_eq!(
        a.len(),
        1,
        "the decision is behaviour, not infrastructure: {a:?}"
    );
    assert_eq!(a, shape(decision(Some("returns"), FlowWhy::Switched, 990)));
    assert_ne!(
        a,
        shape(decision(Some("order_status"), FlowWhy::Switched, 950))
    );
    assert_ne!(a, shape(decision(Some("returns"), FlowWhy::Unchanged, 950)));
}

// ---- FS-5: the flow switched in the turn loop ----

/// What one classifier call was asked: the conversation before, the latest message, the option keys.
type Asked = (Vec<(String, String)>, String, Vec<String>);

/// A classifier double: hands out queued answers in order and records what it was asked.
#[derive(Default)]
struct ScriptedClassifier {
    answers: std::sync::Mutex<std::collections::VecDeque<Result<Classification, ClassifyError>>>,
    asked: std::sync::Mutex<Vec<Asked>>,
}

#[async_trait::async_trait]
impl TurnClassifier for ScriptedClassifier {
    async fn classify(&self, req: &ClassifyRequest<'_>) -> Result<Classification, ClassifyError> {
        self.asked.lock().unwrap().push((
            req.conversation.to_vec(),
            req.latest.to_string(),
            req.options.keys().cloned().collect(),
        ));
        // Books its call as the real client does, so a test can count it.
        if let Some(sink) = req.usage {
            sink.record(Usage {
                role: "classifier".into(),
                model: "scripted".into(),
                prompt_tokens: 1,
                completion_tokens: 0,
                estimated: false,
                attempts: 1,
                latency_ms: 0,
                tools_tokens: 0,
                cached_tokens: 0,
            });
        }
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Err(ClassifyError::Unavailable("nothing queued".into())))
    }
}

/// The classifier's answer in thousandths over general, travel and weather.
fn says(general: u16, travel: u16, weather: u16) -> Result<Classification, ClassifyError> {
    Ok(Classification::new(std::collections::BTreeMap::from([
        ("general".to_string(), Permille::new(general).unwrap()),
        ("travel".to_string(), Permille::new(travel).unwrap()),
        ("weather".to_string(), Permille::new(weather).unwrap()),
    ]))
    .unwrap())
}

/// A flow whose one action offers `tool` once `user.city` is known.
fn flow_offering(id: &str, tool: &str) -> FlowDef {
    let mut f = city_flow(id, &format!("Everything about {id}."));
    f.actions[0].component = tool.to_string();
    f
}

/// weather offers `echo`, travel offers `other`; both need the city.
fn weather_and_travel() -> Arc<FlowSet> {
    Arc::new(
        FlowSet::new(vec![
            flow_offering("weather", "echo"),
            flow_offering("travel", "other"),
        ])
        .unwrap(),
    )
}

/// One session over several turns: the emitter's calls per turn and the stored events.
struct Session {
    engine: Engine,
    store: Arc<InMemoryStore>,
    seen: Seen,
}

impl Session {
    async fn new(cfg: EngineConfig, city_known: bool) -> Self {
        let store = Arc::new(InMemoryStore::new());
        if city_known {
            store
                .put_fact(Fact {
                    key: "user.city".into(),
                    value: serde_json::json!("Oslo"),
                    confidence: 1.0,
                    last_validated: Timestamp(1),
                    prov: Provenance::Constant,
                    valid_from: Timestamp(1),
                    ..Default::default()
                })
                .await
                .unwrap();
        }
        let seen: Seen = Default::default();
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(Probe {
            seen: seen.clone(),
            first: None,
            count: AtomicUsize::new(1),
        }));
        b.set_memory(store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        b.add_tool(Arc::new(other_tool()));
        let engine = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)));
        Self {
            engine,
            store,
            seen,
        }
    }

    /// Runs one turn and returns the legal names and guidance of its first emitter call.
    async fn turn(&self, text: &str) -> (Vec<String>, Vec<String>) {
        let before = self.seen.lock().unwrap().len();
        self.engine
            .run_turn(Incoming {
                session: SessionId("switch".into()),
                text: text.into(),
            })
            .await
            .unwrap();
        let first = self.seen.lock().unwrap()[before].clone();
        first
    }

    /// Every recorded flow decision, as (flow on, why).
    async fn decisions(&self) -> Vec<(Option<String>, nscore::flow::FlowWhy)> {
        self.store
            .load(&SessionId("switch".into()))
            .await
            .unwrap()
            .into_iter()
            .filter_map(|e| match e.kind {
                EventKind::FlowDecided { on, why, .. } => Some((on, why)),
                _ => None,
            })
            .collect()
    }
}

fn switching(classifier: Option<Arc<ScriptedClassifier>>) -> EngineConfig {
    EngineConfig {
        flows: Some(weather_and_travel()),
        flow_classifier: classifier.map(|c| c as Arc<dyn TurnClassifier>),
        ..EngineConfig::default()
    }
}

fn has(names: &[String], name: &str) -> bool {
    names.iter().any(|n| n == name)
}

#[tokio::test]
async fn a_confident_answer_switches_a_flow_on_and_its_tool_is_offered() {
    use nscore::flow::FlowWhy;
    let classifier = Arc::new(ScriptedClassifier::default());
    classifier
        .answers
        .lock()
        .unwrap()
        .push_back(says(0, 1000, 0));
    let s = Session::new(switching(Some(classifier.clone())), true).await;
    let (names, guidance) = s.turn("a train to Oslo?").await;
    assert!(
        has(&names, "other") && !has(&names, "echo"),
        "travel is on: {names:?}"
    );
    assert!(
        !guidance
            .iter()
            .any(|g| g.contains("Besides general questions")),
        "{guidance:?}"
    );
    assert_eq!(
        s.decisions().await,
        [(Some("travel".into()), FlowWhy::Switched)]
    );
    let asked = classifier.asked.lock().unwrap().clone();
    assert_eq!(asked[0].1, "a train to Oslo?");
    assert!(
        asked[0].0.is_empty(),
        "no turn before the first: {:?}",
        asked[0].0
    );
    assert_eq!(asked[0].2, ["closing", "general", "travel", "weather"]);
}

#[tokio::test]
async fn a_second_flow_takes_over_with_the_detail_already_known() {
    use nscore::flow::FlowWhy;
    let classifier = Arc::new(ScriptedClassifier::default());
    classifier
        .answers
        .lock()
        .unwrap()
        .extend([says(0, 1000, 0), says(0, 20, 980)]);
    let s = Session::new(switching(Some(classifier.clone())), true).await;
    s.turn("a train to Oslo?").await;
    let (names, _) = s.turn("and will it rain there?").await;
    assert!(
        has(&names, "echo") && !has(&names, "other"),
        "weather is on: {names:?}"
    );
    assert_eq!(
        s.decisions().await,
        [
            (Some("travel".into()), FlowWhy::Switched),
            (Some("weather".into()), FlowWhy::Switched)
        ]
    );
    // The second question saw the first turn: the customer's line and the reply.
    let asked = classifier.asked.lock().unwrap().clone();
    assert_eq!(asked[1].0.len(), 2, "{:?}", asked[1].0);
    assert_eq!(
        asked[1].0[0],
        ("customer".to_string(), "a train to Oslo?".to_string())
    );
    assert_eq!(asked[1].0[1].0, "assistant");
}

#[tokio::test]
async fn general_interrupts_a_flow_that_waits_and_ends_one_that_does_not() {
    use nscore::flow::FlowWhy;
    // The city is unknown, so weather waits for it: a side question that is confidently general
    // leaves it, and the general bot is told to offer it back (flow-closing plan).
    let classifier = Arc::new(ScriptedClassifier::default());
    classifier
        .answers
        .lock()
        .unwrap()
        .extend([says(0, 0, 1000), says(1000, 0, 0)]);
    let s = Session::new(switching(Some(classifier)), false).await;
    s.turn("weather?").await;
    let (_, guidance) = s.turn("Do you sell umbrellas?").await;
    assert!(
        guidance[0].starts_with("Besides general questions")
            && guidance[0]
                .contains("The customer was in the middle of weather, which still needs: city."),
        "{guidance:?}"
    );
    assert_eq!(
        s.decisions().await,
        [
            (Some("weather".into()), FlowWhy::Switched),
            (None, FlowWhy::Interrupted)
        ]
    );

    // The city is known, so weather waits for nothing: a confident general ends it.
    let classifier = Arc::new(ScriptedClassifier::default());
    classifier
        .answers
        .lock()
        .unwrap()
        .extend([says(0, 0, 1000), says(1000, 0, 0)]);
    let s = Session::new(switching(Some(classifier)), true).await;
    s.turn("weather in Oslo?").await;
    let (names, guidance) = s.turn("thanks, bye").await;
    assert!(
        !has(&names, "echo") && !has(&names, "other"),
        "general again: {names:?}"
    );
    assert!(
        guidance[0].contains("Besides general questions"),
        "{guidance:?}"
    );
    assert_eq!(s.decisions().await[1], (None, FlowWhy::Ended));
}

#[tokio::test]
async fn a_timeout_or_an_unsure_answer_keeps_the_flow_on() {
    use nscore::flow::FlowWhy;
    let classifier = Arc::new(ScriptedClassifier::default());
    classifier.answers.lock().unwrap().extend([
        says(0, 0, 1000),
        Err(ClassifyError::Timeout),
        says(0, 640, 360),
    ]);
    let s = Session::new(switching(Some(classifier)), true).await;
    s.turn("weather in Oslo?").await;
    let (names, _) = s.turn("hm").await;
    assert!(has(&names, "echo"), "{names:?}");
    let (names, _) = s.turn("or a train").await;
    assert!(
        has(&names, "echo") && !has(&names, "other"),
        "0.64 is below 0.7: {names:?}"
    );
    let decisions = s.decisions().await;
    assert_eq!(decisions[1], (Some("weather".into()), FlowWhy::KeptOnError));
    assert_eq!(
        decisions[2],
        (Some("weather".into()), FlowWhy::KeptLowConfidence)
    );
}

#[tokio::test]
async fn several_flows_and_no_classifier_stay_general_and_say_so() {
    use nscore::flow::FlowWhy;
    let s = Session::new(switching(None), true).await;
    let (names, _) = s.turn("weather in Oslo?").await;
    assert!(!has(&names, "echo") && !has(&names, "other"), "{names:?}");
    assert_eq!(s.decisions().await, [(None, FlowWhy::NoClassifier)]);
}

#[tokio::test]
async fn a_set_of_one_flow_records_no_decision() {
    let classifier = Arc::new(ScriptedClassifier::default());
    let cfg = EngineConfig {
        flows: Some(Arc::new(
            FlowSet::new(vec![flow_offering("weather", "echo")]).unwrap(),
        )),
        flow_classifier: Some(classifier.clone() as Arc<dyn TurnClassifier>),
        ..EngineConfig::default()
    };
    let s = Session::new(cfg, true).await;
    let (names, _) = s.turn("weather in Oslo?").await;
    assert!(has(&names, "echo"), "{names:?}");
    assert!(s.decisions().await.is_empty());
    assert!(
        classifier.asked.lock().unwrap().is_empty(),
        "nothing to choose, nothing asked"
    );
}

#[tokio::test]
async fn a_recorded_session_replays_with_its_answers_read_back() {
    use nsengine::replay::{diff, replay_with, ReplayOptions};
    let classifier = Arc::new(ScriptedClassifier::default());
    classifier.answers.lock().unwrap().extend([
        says(0, 1000, 0),
        says(0, 20, 980),
        says(1000, 0, 0),
    ]);
    // The city stays unknown: a fact put in the store outside the log is not something a replay can
    // know, and "is the flow waiting" depends on it.
    let s = Session::new(switching(Some(classifier)), false).await;
    for text in ["a train to Oslo?", "and the weather?", "thanks"] {
        s.turn(text).await;
    }
    let sid = SessionId("switch".into());
    let recorded = s.store.load(&sid).await.unwrap();
    let opts = ReplayOptions {
        flows: Some(weather_and_travel()),
        ..ReplayOptions::default()
    };
    let replayed = replay_with(sid.clone(), &recorded, opts).await.unwrap();
    diff(&recorded, &replayed.events).unwrap();

    // Without the flows a replay cannot rebuild the decisions, and says so by diverging.
    let bare = replay_with(sid, &recorded, ReplayOptions::default())
        .await
        .unwrap();
    assert!(diff(&recorded, &bare.events).is_err());
}

/// An irreversible tool, so a proposal of it is staged and waits for the customer's yes.
struct RefundTool {
    spec: ActionSpec,
}

fn refund_tool() -> RefundTool {
    RefundTool {
        spec: ActionSpec {
            name: "refund".into(),
            description: "refund an order".into(),
            args_schema: serde_json::json!({"type": "object", "properties": {}}),
            side_effect: SideEffect::Irreversible,
            residual_policy: Default::default(),
            dedupe_tag: None,
        },
    }
}

#[async_trait::async_trait]
impl Tool for RefundTool {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }
    async fn call(
        &self,
        _args: &serde_json::Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput {
            summary: "refunded".into(),
            artifact: None,
            trust: Trust::System,
        })
    }
}

#[tokio::test]
async fn a_yes_to_a_staged_action_asks_no_classifier_and_the_action_runs() {
    use nscore::flow::FlowWhy;
    use nsengine::replay::{diff, replay_with, ReplayOptions};
    // travel offers the irreversible refund, weather offers echo; neither needs a detail here.
    let mut travel = flow_offering("travel", "refund");
    travel.required_roles.clear();
    travel.actions[0].when = serde_json::from_value(serde_json::json!({"when": "always"})).unwrap();
    let flows = Arc::new(FlowSet::new(vec![travel, flow_offering("weather", "echo")]).unwrap());
    let classifier = Arc::new(ScriptedClassifier::default());
    // The second answer would end the flow if it were asked for; it must not be.
    classifier
        .answers
        .lock()
        .unwrap()
        .extend([says(0, 1000, 0), says(1000, 0, 0)]);
    let store = Arc::new(InMemoryStore::new());
    let sid = SessionId("confirm".into());
    let engine = |action: &str| {
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(vec![Proposal {
            rationale: "".into(),
            action: action.into(),
            args: serde_json::json!({}),
        }])));
        b.set_memory(store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        b.add_tool(Arc::new(refund_tool()));
        let cfg = EngineConfig {
            flows: Some(flows.clone()),
            flow_classifier: Some(classifier.clone() as Arc<dyn TurnClassifier>),
            ..EngineConfig::default()
        };
        Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)))
    };
    for (text, action) in [("refund my trip", "refund"), ("yes", "confirm_pending")] {
        engine(action)
            .run_turn(Incoming {
                session: sid.clone(),
                text: text.into(),
            })
            .await
            .unwrap();
    }

    let events = store.load(&sid).await.unwrap();
    let decisions: Vec<(Option<String>, FlowWhy)> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::FlowDecided { on, why, .. } => Some((on.clone(), *why)),
            _ => None,
        })
        .collect();
    assert_eq!(
        decisions,
        [
            (Some("travel".into()), FlowWhy::Switched),
            (Some("travel".into()), FlowWhy::KeptWaiting)
        ]
    );
    assert_eq!(
        classifier.asked.lock().unwrap().len(),
        1,
        "a bare yes is not asked about"
    );
    assert!(
        events.iter().any(|e| e.turn == 2
            && matches!(&e.kind, EventKind::ToolCalled { action, .. } if action == "refund")),
        "the confirmed refund ran on turn 2"
    );
    // The one classifier call is booked as its own model call, the moment it returns.
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(&e.kind, EventKind::ModelCall { usage, .. } if usage.role == "classifier"))
            .count(),
        1,
        "one classifier call, one ModelCall"
    );

    let opts = ReplayOptions {
        flows: Some(flows.clone()),
        known_specs: vec![refund_tool().spec().clone()],
        ..ReplayOptions::default()
    };
    let replayed = replay_with(sid, &events, opts).await.unwrap();
    diff(&events, &replayed.events).unwrap();
}
