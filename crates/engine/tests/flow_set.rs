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
