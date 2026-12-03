//! The company's flows as a graph in the turn loop (handoffs plan, FH-2): an edge of the flow on fires
//! right after its action's tool returns, the turn goes on with the next flow's tools and note, a
//! back-edge clears the details it names, the rest node is where the conversation sits when no other
//! flow is on, and all of it replays.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::flow::{FlowDef, FlowSet, FlowWhy};
use nscore::*;
use nsengine::replay::{diff, replay_with, ReplayOptions};
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};
use serde_json::json;
use std::collections::VecDeque;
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

/// Proposes its steps in order, then answers; records what each call was offered and shown.
struct Script {
    steps: Mutex<VecDeque<(String, serde_json::Value)>>,
    seen: Seen,
}

#[async_trait::async_trait]
impl Emitter for Script {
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
            .steps
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(("respond_directly".into(), json!({})));
        Ok(Proposal {
            rationale: "".into(),
            action,
            args,
        })
    }
}

/// How a shop tool answers.
#[derive(Clone, Copy)]
enum Answer {
    Done,
    Refused,
    Broken,
}

struct ShopTool {
    spec: ActionSpec,
    answer: Answer,
}

#[async_trait::async_trait]
impl Tool for ShopTool {
    fn spec(&self) -> &ActionSpec {
        &self.spec
    }
    async fn call(
        &self,
        _args: &serde_json::Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutput, ToolError> {
        match self.answer {
            Answer::Done => Ok(ToolOutput {
                summary: format!("{} done", self.spec.name),
                artifact: None,
                trust: Trust::System,
            }),
            Answer::Refused => Err(ToolError::Failed {
                kind: REFUSED.into(),
                detail: "only a delivered order can be returned".into(),
            }),
            Answer::Broken => Err(ToolError::Failed {
                kind: "unavailable".into(),
                detail: "the shop is down".into(),
            }),
        }
    }
}

fn tool(name: &str, answer: Answer, side_effect: SideEffect) -> Arc<dyn Tool> {
    Arc::new(ShopTool {
        spec: ActionSpec {
            name: name.into(),
            description: format!("the {name} tool"),
            args_schema: json!({"type": "object", "properties": {}}),
            side_effect,
            residual_policy: Default::default(),
            dedupe_tag: None,
        },
        answer,
    })
}

fn flow(v: serde_json::Value) -> FlowDef {
    serde_json::from_value(v).unwrap()
}

/// returns: opens a return once the email and order are known; refused → rest, an exchange →
/// exchange, otherwise → pickup.
fn returns() -> FlowDef {
    flow(json!({
        "id": "returns", "version": 1, "description": "Sending something back.",
        "roles": {"email": "customer.email", "order": "order.number", "resolution": "return.resolution"},
        "required_roles": ["email", "order"],
        "actions": [{
            "name": "open", "component": "request_return", "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": ["email", "order"]},
            "then": [
                {"on": "refused", "to": "rest"},
                {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["exchange"]}},
                 "to": "exchange"},
                {"to": "pickup"}
            ]
        }],
        "fast_path": [], "reply_template": null
    }))
}

/// pickup: books a courier (no edge), or cancels and goes back to returns, clearing the order and the
/// resolution (roles of returns, the target).
fn pickup() -> FlowDef {
    flow(json!({
        "id": "pickup", "version": 1, "description": "Booking the courier.",
        "roles": {"order": "order.number", "date": "pickup.date"},
        "required_roles": ["date"],
        "actions": [
            {"name": "book", "component": "book_pickup", "reads": [], "writes": [],
             "write_scope": "conversation", "args": {}, "when": {"when": "always"}},
            {"name": "cancel", "component": "cancel_pickup", "reads": [], "writes": [],
             "write_scope": "conversation", "args": {}, "when": {"when": "always"},
             "then": [{"to": "returns", "forget": ["order", "resolution"]}]}
        ],
        "fast_path": [], "reply_template": null
    }))
}

fn simple(id: &str, tool: &str) -> FlowDef {
    flow(json!({
        "id": id, "version": 1, "description": format!("The {id} flow."),
        "roles": {"email": "customer.email"},
        "required_roles": [],
        "actions": [{"name": "go", "component": tool, "reads": [], "writes": [],
                     "write_scope": "conversation", "args": {}, "when": {"when": "always"}}],
        "fast_path": [], "reply_template": null
    }))
}

fn shop(rest: Option<&str>) -> Arc<FlowSet> {
    Arc::new(
        FlowSet::new(vec![
            returns(),
            pickup(),
            simple("exchange", "swap_item"),
            simple("triage", "find_customer"),
        ])
        .unwrap()
        .with_rest(rest.map(str::to_string)),
    )
}

/// A classifier double: hands out queued answers, records the options it was offered.
#[derive(Default)]
struct Jev {
    answers: Mutex<VecDeque<Classification>>,
    options: Mutex<Vec<Vec<String>>>,
}

#[async_trait::async_trait]
impl TurnClassifier for Jev {
    async fn classify(&self, req: &ClassifyRequest<'_>) -> Result<Classification, ClassifyError> {
        self.options
            .lock()
            .unwrap()
            .push(req.options.keys().cloned().collect());
        self.answers
            .lock()
            .unwrap()
            .pop_front()
            .ok_or(ClassifyError::Unavailable("nothing queued".into()))
    }
}

/// Jev, certain of one option.
fn sure(option: &str) -> Classification {
    Classification::new([(option.to_string(), Permille::new(1000).unwrap())].into()).unwrap()
}

/// One conversation: each turn runs on a fresh engine over the same store.
struct Chat {
    store: Arc<InMemoryStore>,
    sid: SessionId,
    flows: Option<Arc<FlowSet>>,
    flow: Option<Arc<FlowDef>>,
    jev: Arc<Jev>,
    /// Whether the engine has a classifier at all (the test chat has none without an API key).
    classifier: bool,
    request_return: (Answer, SideEffect),
    seen: Seen,
}

impl Chat {
    fn new(flows: Arc<FlowSet>, answers: Vec<Classification>) -> Self {
        let jev = Arc::new(Jev::default());
        jev.answers.lock().unwrap().extend(answers);
        Self {
            store: Arc::new(InMemoryStore::new()),
            sid: SessionId("handoff".into()),
            flows: Some(flows),
            flow: None,
            jev,
            classifier: true,
            request_return: (Answer::Done, SideEffect::Pure),
            seen: Default::default(),
        }
    }

    /// Runs one turn on `text`, the emitter proposing `steps` in order; returns this turn's calls.
    async fn turn(
        &self,
        text: &str,
        steps: &[(&str, serde_json::Value)],
    ) -> Vec<(Vec<String>, Vec<String>)> {
        let before = self.seen.lock().unwrap().len();
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(Script {
            steps: Mutex::new(
                steps
                    .iter()
                    .map(|(a, v)| (a.to_string(), v.clone()))
                    .collect(),
            ),
            seen: self.seen.clone(),
        }));
        b.set_memory(self.store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        for t in self.tools() {
            b.add_tool(t);
        }
        let cfg = EngineConfig {
            flows: self.flows.clone(),
            flow: self.flow.clone(),
            flow_classifier: self
                .classifier
                .then(|| self.jev.clone() as Arc<dyn TurnClassifier>),
            ..EngineConfig::default()
        };
        Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)))
            .run_turn(Incoming {
                session: self.sid.clone(),
                text: text.into(),
            })
            .await
            .unwrap();
        let calls = self.seen.lock().unwrap()[before..].to_vec();
        calls
    }

    fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let (answer, side_effect) = self.request_return;
        vec![
            tool("request_return", answer, side_effect),
            tool("book_pickup", Answer::Done, SideEffect::Pure),
            tool("cancel_pickup", Answer::Done, SideEffect::Pure),
            tool("swap_item", Answer::Done, SideEffect::Pure),
            tool("find_customer", Answer::Done, SideEffect::Pure),
            tool("other", Answer::Done, SideEffect::Pure),
        ]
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

    async fn calls_of(&self, action: &str) -> usize {
        self.events()
            .await
            .iter()
            .filter(|e| matches!(&e.kind, EventKind::ToolCalled { action: a, .. } if a == action))
            .count()
    }

    async fn holds(&self, key: &str) -> bool {
        self.store
            .facts("global", "")
            .await
            .unwrap()
            .iter()
            .any(|f| f.key == key)
    }

    /// Replays the session with the set and compares it with the recording.
    async fn replays(&self) {
        let recorded = self.events().await;
        let opts = ReplayOptions {
            flows: self.flows.clone(),
            ..ReplayOptions::default()
        };
        let replayed = replay_with(self.sid.clone(), &recorded, opts)
            .await
            .unwrap();
        diff(&recorded, &replayed.events).unwrap();
    }
}

fn remember(key: &str, value: &str) -> (&'static str, serde_json::Value) {
    ("remember_fact", json!({"key": key, "value": value}))
}

fn call(tool: &'static str) -> (&'static str, serde_json::Value) {
    (tool, json!({}))
}

const OPENING: &str = "return order ZR-1 for jana@example.com, I want an exchange";

fn has(names: &[String], name: &str) -> bool {
    names.iter().any(|n| n == name)
}

fn mentions(guidance: &[String], text: &str) -> bool {
    guidance.iter().any(|g| g.contains(text))
}

#[tokio::test]
async fn a_tool_that_returned_well_hands_the_turn_to_the_next_flow() {
    let chat = Chat::new(shop(None), vec![sure("returns")]);
    let calls = chat
        .turn(
            OPENING,
            &[
                remember("customer.email", "jana@example.com"),
                remember("order.number", "ZR-1"),
                call("request_return"),
            ],
        )
        .await;
    // While returns is on, its note names the values its role_is edge looks for.
    assert!(
        mentions(
            &calls[0].1,
            "resolution (key return.resolution): one of exchange"
        ),
        "{:?}",
        calls[0].1
    );
    // The call after request_return: pickup's tools and note, not returns'.
    let (names, guidance) = &calls[3];
    assert!(
        has(names, "book_pickup") && has(names, "cancel_pickup"),
        "{names:?}"
    );
    assert!(!has(names, "request_return"), "{names:?}");
    assert!(
        mentions(guidance, "Flow pickup: still needed: date"),
        "{guidance:?}"
    );
    assert_eq!(
        chat.decisions().await,
        [
            (Some("returns".into()), FlowWhy::Switched),
            (Some("pickup".into()), FlowWhy::HandedOff)
        ]
    );
    chat.replays().await;
}

#[tokio::test]
async fn a_refusal_takes_the_refused_edge_and_another_error_takes_none() {
    let mut chat = Chat::new(shop(None), vec![sure("returns")]);
    chat.request_return = (Answer::Refused, SideEffect::Pure);
    let calls = chat
        .turn(
            OPENING,
            &[
                remember("customer.email", "jana@example.com"),
                remember("order.number", "ZR-1"),
                call("request_return"),
            ],
        )
        .await;
    // `to: rest` with no rest flow: the general bot.
    assert!(
        mentions(&calls[3].1, "Besides general questions"),
        "{:?}",
        calls[3].1
    );
    assert_eq!(
        chat.decisions().await[1],
        (None, FlowWhy::HandedOff),
        "refused → rest"
    );
    chat.replays().await;

    let mut chat = Chat::new(shop(None), vec![sure("returns")]);
    chat.request_return = (Answer::Broken, SideEffect::Pure);
    chat.turn(
        OPENING,
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-1"),
            call("request_return"),
        ],
    )
    .await;
    assert_eq!(
        chat.decisions().await,
        [(Some("returns".into()), FlowWhy::Switched)]
    );
}

#[tokio::test]
async fn a_condition_on_a_detail_picks_the_edge() {
    let chat = Chat::new(shop(None), vec![sure("returns")]);
    chat.turn(
        OPENING,
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-1"),
            remember("return.resolution", "Exchange"),
            call("request_return"),
        ],
    )
    .await;
    assert_eq!(
        chat.decisions().await[1],
        (Some("exchange".into()), FlowWhy::HandedOff)
    );
    chat.replays().await;
}

#[tokio::test]
async fn a_back_edge_clears_what_it_names_and_the_earlier_flow_asks_again() {
    let chat = Chat::new(shop(None), vec![sure("returns"), sure("pickup")]);
    chat.turn(
        OPENING,
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-1"),
            call("request_return"),
        ],
    )
    .await;
    let calls = chat
        .turn("wrong order, cancel that", &[call("cancel_pickup")])
        .await;
    assert!(!chat.holds("order.number").await, "the order is forgotten");
    assert!(chat.holds("customer.email").await, "the email is kept");
    // return.resolution was never given: its forget is recorded and refuses nothing.
    assert_eq!(chat.calls_of("forget_fact").await, 2);
    assert!(
        !chat
            .events()
            .await
            .iter()
            .any(|e| matches!(e.kind, EventKind::Rejected { .. })),
        "no rejection"
    );
    let (names, guidance) = &calls[1];
    assert!(!has(names, "request_return"), "{names:?}");
    assert!(
        mentions(guidance, "Flow returns: still needed: order"),
        "{guidance:?}"
    );
    assert_eq!(
        chat.decisions().await[2..],
        [
            (Some("pickup".into()), FlowWhy::Unchanged),
            (Some("returns".into()), FlowWhy::HandedOff)
        ]
    );
    chat.replays().await;
}

#[tokio::test]
async fn a_flow_with_no_edge_stays_on_after_its_tool() {
    let chat = Chat::new(shop(None), vec![sure("returns"), sure("pickup")]);
    chat.turn(
        OPENING,
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-1"),
            call("request_return"),
        ],
    )
    .await;
    chat.turn("Friday please", &[call("book_pickup")]).await;
    assert_eq!(
        chat.decisions().await.last(),
        Some(&(Some("pickup".into()), FlowWhy::Unchanged)),
        "no automatic return"
    );
}

#[tokio::test]
async fn the_rest_flow_is_on_at_the_start_and_keeps_the_general_bot_s_tools() {
    let chat = Chat::new(shop(Some("triage")), vec![sure("general")]);
    let calls = chat.turn("hello", &[]).await;
    assert_eq!(
        chat.decisions().await,
        [(Some("triage".into()), FlowWhy::Unchanged)]
    );
    let (names, guidance) = &calls[0];
    assert!(
        has(names, "find_customer") && has(names, "other"),
        "{names:?}"
    );
    assert!(!has(names, "request_return"), "{names:?}");
    assert!(
        mentions(guidance, "Besides general questions") && !mentions(guidance, "- triage"),
        "{guidance:?}"
    );
    // The rest flow is no option of Jev's own: `general` stands for it. `closing` is the option for
    // a customer who is done (flow-closing plan).
    let options = chat.jev.options.lock().unwrap()[0].clone();
    assert_eq!(
        options,
        ["closing", "exchange", "general", "pickup", "returns"]
    );
    chat.replays().await;
}

/// With no classifier nothing switches, but the rest flow is still on from the first turn, with the
/// general bot's tools beside its own (review of FH-2: only this path depends on `decide_flow`
/// putting the rest flow on itself).
#[tokio::test]
async fn without_a_classifier_the_rest_flow_is_on() {
    let mut chat = Chat::new(shop(Some("triage")), vec![]);
    chat.classifier = false;
    let calls = chat.turn("hello", &[]).await;
    assert_eq!(
        chat.decisions().await,
        [(Some("triage".into()), FlowWhy::NoClassifier)]
    );
    let (names, _) = &calls[0];
    assert!(
        has(names, "find_customer") && has(names, "other"),
        "{names:?}"
    );
    assert!(!has(names, "request_return"), "{names:?}");
}

#[tokio::test]
async fn an_edge_to_rest_puts_the_rest_flow_on() {
    let mut chat = Chat::new(shop(Some("triage")), vec![sure("returns")]);
    chat.request_return = (Answer::Refused, SideEffect::Pure);
    let calls = chat
        .turn(
            OPENING,
            &[
                remember("customer.email", "jana@example.com"),
                remember("order.number", "ZR-1"),
                call("request_return"),
            ],
        )
        .await;
    assert_eq!(
        chat.decisions().await[1],
        (Some("triage".into()), FlowWhy::HandedOff)
    );
    assert!(
        has(&calls[3].0, "find_customer") && has(&calls[3].0, "other"),
        "{:?}",
        calls[3].0
    );
    chat.replays().await;
}

#[tokio::test]
async fn a_confirmed_action_hands_off() {
    let mut chat = Chat::new(shop(None), vec![sure("returns")]);
    chat.request_return = (Answer::Done, SideEffect::Irreversible);
    chat.turn(
        OPENING,
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-1"),
            call("request_return"),
        ],
    )
    .await;
    chat.turn("yes", &[call("confirm_pending")]).await;
    assert_eq!(
        chat.decisions().await,
        [
            (Some("returns".into()), FlowWhy::Switched),
            (Some("returns".into()), FlowWhy::KeptWaiting),
            (Some("pickup".into()), FlowWhy::HandedOff)
        ]
    );
}

#[tokio::test]
async fn edges_do_nothing_for_a_flow_run_alone_or_a_set_without_the_target() {
    let steps = [
        remember("customer.email", "jana@example.com"),
        remember("order.number", "ZR-1"),
        call("request_return"),
    ];
    // `cfg.flow` alone, and a set of one with a rest flow named: no decision, no capabilities line.
    let mut alone = Chat::new(shop(None), vec![]);
    alone.flows = None;
    alone.flow = Some(Arc::new(returns()));
    let calls = alone.turn(OPENING, &steps).await;
    assert!(alone.decisions().await.is_empty());
    assert!(has(&calls[3].0, "request_return"), "{:?}", calls[3].0);

    let one = Chat::new(
        Arc::new(
            FlowSet::new(vec![returns()])
                .unwrap()
                .with_rest(Some("returns".into())),
        ),
        vec![],
    );
    let calls = one.turn(OPENING, &steps).await;
    assert!(one.decisions().await.is_empty());
    assert!(
        !calls
            .iter()
            .any(|(_, g)| mentions(g, "Besides general questions")),
        "{calls:?}"
    );

    // A set without pickup: the default edge is inert, returns stays on.
    let without = Chat::new(
        Arc::new(FlowSet::new(vec![returns(), simple("triage", "find_customer")]).unwrap()),
        vec![sure("returns")],
    );
    without.turn(OPENING, &steps).await;
    assert_eq!(
        without.decisions().await,
        [(Some("returns".into()), FlowWhy::Switched)]
    );
    assert_eq!(without.calls_of("forget_fact").await, 0);
}

#[tokio::test]
async fn the_departed_flow_s_tool_is_no_longer_offered() {
    let chat = Chat::new(shop(None), vec![sure("returns")]);
    chat.turn(
        OPENING,
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-1"),
            call("request_return"),
            call("request_return"),
        ],
    )
    .await;
    assert_eq!(chat.calls_of("request_return").await, 1);
    assert!(
        chat.events().await.iter().any(|e| matches!(
            &e.kind,
            EventKind::Rejected {
                reason: RejectReason::IllegalAction { action },
                ..
            } if action == "request_return"
        )),
        "refused as not offered"
    );
}
