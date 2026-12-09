//! Conversations plan K8 (3b, Q14 b): in a verified web customer's conversations the facts about
//! the customer carry over, and the details a flow collects stay in the conversation they were
//! given in. One engine per bot, as serve runs it, over the in-memory store; the session ids are
//! `{bot}/web/{sub}` (the default conversation) and `{bot}/web/{sub}/{c}`, scoped as 3b says.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nscore::chat::Shape;
use nscore::flow::{FlowDef, FlowSet};
use nscore::*;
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

/// The fact keys each emitter call was shown.
type Shown = Arc<Mutex<Vec<Vec<String>>>>;

/// Plays the queued steps, one per emitter call, then answers "ok". The queue is the harness's, so
/// one engine serves every turn of a test.
struct Script {
    steps: Arc<Mutex<VecDeque<(String, serde_json::Value)>>>,
    shown: Shown,
}

impl Script {
    fn next(&self, ctx: &EmitterContext) -> Emission {
        self.shown
            .lock()
            .unwrap()
            .push(ctx.facts.iter().map(|f| f.key.clone()).collect());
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
                    args: json!({}),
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
        _legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        Ok(self.next(&ctx).proposal)
    }
    async fn propose_or_answer(
        &self,
        ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Emission, EmitError> {
        Ok(self.next(&ctx))
    }
}

/// A classifier certain of whichever flow the test set last.
struct Sure(Arc<Mutex<String>>);

#[async_trait::async_trait]
impl TurnClassifier for Sure {
    async fn classify(&self, _req: &ClassifyRequest<'_>) -> Result<Classification, ClassifyError> {
        let option = self.0.lock().unwrap().clone();
        Ok(Classification::new([(option, Permille::new(1000).unwrap())].into()).unwrap())
    }
}

struct Done(ActionSpec);

#[async_trait::async_trait]
impl Tool for Done {
    fn spec(&self) -> &ActionSpec {
        &self.0
    }
    async fn call(
        &self,
        _args: &serde_json::Value,
        _ctx: &ToolCtx,
    ) -> Result<ToolOutput, ToolError> {
        Ok(ToolOutput {
            summary: format!("{} done", self.0.name),
            artifact: None,
            trust: Trust::System,
        })
    }
}

fn tool(name: &str) -> Arc<dyn Tool> {
    Arc::new(Done(ActionSpec {
        name: name.into(),
        description: format!("the {name} tool"),
        args_schema: json!({"type": "object", "properties": {}}),
        side_effect: SideEffect::Pure,
        residual_policy: Default::default(),
        dedupe_tag: None,
    }))
}

fn flow(v: serde_json::Value) -> FlowDef {
    serde_json::from_value(v).unwrap()
}

/// returns: the customer's email (about the customer) and the order number (a detail), both
/// asked for in a form.
fn returns() -> FlowDef {
    flow(json!({
        "id": "returns", "version": 1, "description": "Sending something back.",
        "roles": {"email": "customer.email", "order": "order.number"},
        "required_roles": ["email", "order"],
        "actions": [{
            "name": "open", "component": "request_return", "reads": [], "writes": [],
            "write_scope": "conversation", "args": {},
            "when": {"when": "roles_filled", "value": ["email", "order"]}
        }],
        "fast_path": [], "reply_template": null,
        "inputs": {
            "email": {"label": "Email", "input": {"type": "email"}},
            "order": {"label": "Order number", "input": {"type": "text"}}
        }
    }))
}

/// pickup: cancelling goes back to returns and forgets the order.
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
             "then": [{"to": "returns", "forget": ["order"]}]}
        ],
        "fast_path": [], "reply_template": null
    }))
}

/// The scope rule of plan 3b: a conversation's session id is its own scope, every other session
/// drops its bot segment (`sales/web/u1` → `web/u1`, `local/shared/a` → `shared/a`).
fn scope_as_3b(sid: &SessionId) -> String {
    if sid.web_owner().is_some_and(|owner| owner != *sid) {
        return sid.0.clone();
    }
    sid.0
        .split_once('/')
        .map_or(sid.0.clone(), |(_bot, rest)| rest.to_string())
}

/// Every fact call the engine made, as `method scope`, and the store underneath.
struct Recording {
    inner: InMemoryStore,
    calls: Mutex<Vec<String>>,
}

impl Recording {
    fn note(&self, method: &str, scope: &str) {
        self.calls.lock().unwrap().push(format!("{method} {scope}"));
    }
}

#[async_trait::async_trait]
impl MemoryStore for Recording {
    async fn append(&self, session: &SessionId, events: &[Event]) -> Result<(), StoreError> {
        self.inner.append(session, events).await
    }
    async fn load(&self, session: &SessionId) -> Result<Vec<Event>, StoreError> {
        self.inner.load(session).await
    }
    async fn search_turns(
        &self,
        session: &SessionId,
        query: &str,
        k: usize,
    ) -> Result<Vec<TurnHit>, StoreError> {
        self.inner.search_turns(session, query, k).await
    }
    async fn put_session_digest(&self, digest: &SessionDigest) -> Result<(), StoreError> {
        self.inner.put_session_digest(digest).await
    }
    async fn session_digests(
        &self,
        scope: &str,
        limit: usize,
    ) -> Result<Vec<SessionDigest>, StoreError> {
        self.inner.session_digests(scope, limit).await
    }
    async fn search_digests(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<SessionDigest>, StoreError> {
        self.inner.search_digests(scope, query, k).await
    }
    async fn facts(&self, scope: &str, key_prefix: &str) -> Result<Vec<Fact>, StoreError> {
        self.note("facts", scope);
        self.inner.facts(scope, key_prefix).await
    }
    async fn fact_history(&self, scope: &str, key: &str) -> Result<Vec<Fact>, StoreError> {
        self.note("fact_history", scope);
        self.inner.fact_history(scope, key).await
    }
    async fn put_fact(&self, fact: Fact) -> Result<(), StoreError> {
        self.note("put_fact", &fact.scope);
        self.inner.put_fact(fact).await
    }
    async fn forget_fact(&self, scope: &str, key: &str, at: Timestamp) -> Result<bool, StoreError> {
        self.note("forget_fact", scope);
        self.inner.forget_fact(scope, key, at).await
    }
    async fn purge_facts(&self, scope: &str) -> Result<usize, StoreError> {
        self.note("purge_facts", scope);
        self.inner.purge_facts(scope).await
    }
    async fn search_facts(
        &self,
        scope: &str,
        query: &str,
        k: usize,
    ) -> Result<Vec<Fact>, StoreError> {
        self.note("search_facts", scope);
        self.inner.search_facts(scope, query, k).await
    }
    async fn scopes(&self) -> Result<Vec<String>, StoreError> {
        self.inner.scopes().await
    }
    async fn artifact(&self, id: &ArtifactId) -> Result<Vec<u8>, StoreError> {
        self.inner.artifact(id).await
    }
    async fn put_artifact(&self, content: Vec<u8>) -> Result<ArtifactId, StoreError> {
        self.inner.put_artifact(content).await
    }
    async fn sessions(&self) -> Result<Vec<SessionId>, StoreError> {
        self.inner.sessions().await
    }
}

/// One bot's engine, kept for every turn of a test, as serve keeps it.
struct Bot {
    store: Arc<Recording>,
    engine: Engine,
    steps: Arc<Mutex<VecDeque<(String, serde_json::Value)>>>,
    shown: Shown,
    flow_on: Arc<Mutex<String>>,
}

impl Bot {
    fn new() -> Self {
        let store = Arc::new(Recording {
            inner: InMemoryStore::new(),
            calls: Mutex::default(),
        });
        let steps = Arc::new(Mutex::new(VecDeque::new()));
        let shown = Shown::default();
        let flow_on = Arc::new(Mutex::new("returns".to_string()));
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(Script {
            steps: steps.clone(),
            shown: shown.clone(),
        }));
        b.set_memory(store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        for name in ["request_return", "book_pickup", "cancel_pickup"] {
            b.add_tool(tool(name));
        }
        let cfg = EngineConfig {
            flows: Some(Arc::new(FlowSet::new(vec![returns(), pickup()]).unwrap())),
            flow_classifier: Some(Arc::new(Sure(flow_on.clone()))),
            chat_elements: true,
            scope_for: Arc::new(scope_as_3b),
            ..EngineConfig::default()
        };
        let engine = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)));
        Self {
            store,
            engine,
            steps,
            shown,
            flow_on,
        }
    }

    /// One turn of `session` on `text`, the emitter playing `steps`.
    async fn turn(
        &self,
        session: &str,
        text: &str,
        steps: &[(&str, serde_json::Value)],
    ) -> chat::Reply {
        self.steps.lock().unwrap().extend(
            steps
                .iter()
                .map(|(action, args)| (action.to_string(), args.clone())),
        );
        self.engine
            .run_turn_full(Incoming::text(SessionId(session.into()), text.into()))
            .await
            .unwrap()
    }

    /// The live value of `key` stored in `scope` itself.
    async fn stored(&self, scope: &str, key: &str) -> Option<serde_json::Value> {
        self.store
            .inner
            .facts(scope, "")
            .await
            .unwrap()
            .into_iter()
            .find(|f| f.key == key)
            .map(|f| f.value)
    }
}

fn remember(key: &str, value: &str) -> (&'static str, serde_json::Value) {
    ("remember_fact", json!({"key": key, "value": value}))
}

/// The roles of the form under `reply`, if it carries one.
fn form_roles(reply: &chat::Reply) -> Option<Vec<String>> {
    reply.elements.iter().find_map(|e| match &e.shape {
        Shape::Form { fields } => Some(fields.iter().map(|f| f.role.clone()).collect()),
        _ => None,
    })
}

const C1: &str = "sales/web/u1/c1";
const C2: &str = "sales/web/u1/c2";
const C3: &str = "sales/web/u1/c3";
const DEFAULT: &str = "sales/web/u1";
const CUSTOMER: &str = "web/u1";

#[tokio::test]
async fn a_new_conversation_asks_again_for_the_order_given_in_another_but_not_the_email() {
    let bot = Bot::new();
    bot.turn(
        C1,
        "return order ZR-1 for jana@example.com",
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-1"),
        ],
    )
    .await;
    let reply = bot.turn(C2, "I want to send something back", &[]).await;
    assert_eq!(form_roles(&reply), Some(vec!["order".to_string()]));
}

#[tokio::test]
async fn a_conversation_keeps_its_order_after_another_stores_one() {
    let bot = Bot::new();
    bot.turn(C1, "order ZR-1", &[remember("order.number", "ZR-1")])
        .await;
    bot.turn(C2, "order ZR-2", &[remember("order.number", "ZR-2")])
        .await;
    assert_eq!(bot.stored(C1, "order.number").await, Some(json!("ZR-1")));
    assert_eq!(bot.stored(C2, "order.number").await, Some(json!("ZR-2")));
    assert_eq!(bot.stored(CUSTOMER, "order.number").await, None);
}

#[tokio::test]
async fn the_default_conversations_order_is_not_in_a_new_conversation() {
    let bot = Bot::new();
    bot.turn(
        DEFAULT,
        "return order ZR-0 for jana@example.com",
        &[
            remember("customer.email", "jana@example.com"),
            remember("order.number", "ZR-0"),
        ],
    )
    .await;
    assert_eq!(
        bot.stored(CUSTOMER, "order.number").await,
        Some(json!("ZR-0"))
    );
    let reply = bot.turn(C3, "I want to send something back", &[]).await;
    assert_eq!(form_roles(&reply), Some(vec!["order".to_string()]));
}

#[tokio::test]
async fn a_fact_no_flow_names_told_in_one_conversation_is_shown_in_another() {
    let bot = Bot::new();
    bot.turn(C1, "my pet is called Rex", &[remember("pet.name", "Rex")])
        .await;
    assert_eq!(bot.stored(CUSTOMER, "pet.name").await, Some(json!("Rex")));
    let before = bot.shown.lock().unwrap().len();
    bot.turn(C2, "what is my pet name", &[]).await;
    let shown = bot.shown.lock().unwrap()[before..].to_vec();
    assert!(
        shown
            .iter()
            .any(|keys| keys.iter().any(|k| k == "pet.name")),
        "{shown:?}"
    );
}

#[tokio::test]
async fn a_handoff_forget_in_one_conversation_leaves_anothers_order() {
    let bot = Bot::new();
    bot.turn(C1, "order ZR-1", &[remember("order.number", "ZR-1")])
        .await;
    *bot.flow_on.lock().unwrap() = "pickup".into();
    bot.turn(
        C2,
        "cancel the pickup of order ZR-2",
        &[
            remember("order.number", "ZR-2"),
            ("cancel_pickup", json!({})),
        ],
    )
    .await;
    let forgets = bot
        .store
        .inner
        .load(&SessionId(C2.into()))
        .await
        .unwrap()
        .into_iter()
        .filter(
            |e| matches!(&e.kind, EventKind::ToolCalled { action, .. } if action == "forget_fact"),
        )
        .count();
    assert_eq!(forgets, 1, "the handoff forgot the order");
    assert_eq!(bot.stored(C2, "order.number").await, None);
    assert_eq!(bot.stored(C1, "order.number").await, Some(json!("ZR-1")));
}

#[tokio::test]
async fn forget_all_in_a_conversation_purges_it_and_the_customer() {
    let bot = Bot::new();
    // The customer's email, told in the default conversation, sits in the customer's scope.
    bot.turn(
        DEFAULT,
        "my email is jana@example.com",
        &[remember("customer.email", "jana@example.com")],
    )
    .await;
    bot.turn(C1, "order ZR-1", &[remember("order.number", "ZR-1")])
        .await;
    bot.turn(C2, "order ZR-2", &[remember("order.number", "ZR-2")])
        .await;
    assert!(!bot
        .store
        .inner
        .facts(CUSTOMER, "")
        .await
        .unwrap()
        .is_empty());
    bot.turn(
        C2,
        "forget everything about me",
        &[("forget_all", json!({}))],
    )
    .await;
    bot.turn(C2, "yes", &[("confirm_pending", json!({}))]).await;
    assert!(bot.store.inner.facts(C2, "").await.unwrap().is_empty());
    assert!(bot
        .store
        .inner
        .facts(CUSTOMER, "")
        .await
        .unwrap()
        .is_empty());
    // Another conversation's own details are its own: not purged from c2.
    assert_eq!(bot.stored(C1, "order.number").await, Some(json!("ZR-1")));
}

#[tokio::test]
async fn the_default_conversations_reads_and_writes_are_todays() {
    let bot = Bot::new();
    // A conversation first, so the engine knows a route; the default must not use it.
    bot.turn(C1, "order ZR-1", &[remember("order.number", "ZR-1")])
        .await;
    bot.store.calls.lock().unwrap().clear();
    let reply = bot
        .turn(
            DEFAULT,
            "return order ZR-0 for jana@example.com",
            &[
                remember("customer.email", "jana@example.com"),
                remember("order.number", "ZR-0"),
            ],
        )
        .await;
    let calls = bot.store.calls.lock().unwrap().clone();
    assert!(!calls.is_empty());
    assert!(
        calls.iter().all(|c| c.ends_with(&format!(" {CUSTOMER}"))),
        "{calls:?}"
    );
    assert_eq!(
        bot.stored(CUSTOMER, "order.number").await,
        Some(json!("ZR-0"))
    );
    assert_eq!(bot.stored(C1, "order.number").await, Some(json!("ZR-1")));
    assert_eq!(form_roles(&reply), None, "both details are filled");
}

/// The K1 issue: `local/shared/web/x/c1` is a shared-login session named `web/x/c1`. Its scope,
/// `shared/web/x/c1`, has the shape of a conversation scope, but no customer scope is derived for
/// it: it neither sees `web/x`'s facts nor writes there.
#[tokio::test]
async fn a_shared_login_session_shaped_like_a_conversation_gets_no_customer_facts() {
    let bot = Bot::new();
    bot.turn(
        "local/web/x",
        "my email is jana@example.com",
        &[remember("customer.email", "jana@example.com")],
    )
    .await;
    let shared = "local/shared/web/x/c1";
    let reply = bot.turn(shared, "I want to send something back", &[]).await;
    assert_eq!(
        form_roles(&reply),
        Some(vec!["email".to_string(), "order".to_string()])
    );
    bot.turn(
        shared,
        "my email is eva@example.com",
        &[remember("customer.email", "eva@example.com")],
    )
    .await;
    assert_eq!(
        bot.stored("shared/web/x/c1", "customer.email").await,
        Some(json!("eva@example.com"))
    );
    assert_eq!(
        bot.stored("web/x", "customer.email").await,
        Some(json!("jana@example.com"))
    );
}

/// On a bot named `shared`, conversation `c1` of customer `u1` and the shared login named
/// `web/u1/c1` map to the one scope `shared/web/u1/c1`. Once the shared login is seen there, that
/// scope is never split: its writes stay in it, whichever session made them.
#[tokio::test]
async fn a_scope_a_shared_login_also_has_is_never_split_again() {
    let bot = Bot::new();
    bot.turn("shared/web/u1/c1", "hello", &[]).await;
    bot.turn(
        "shared/shared/web/u1/c1",
        "my email is eva@example.com",
        &[remember("customer.email", "eva@example.com")],
    )
    .await;
    assert_eq!(
        bot.stored("shared/web/u1/c1", "customer.email").await,
        Some(json!("eva@example.com"))
    );
    assert_eq!(bot.stored(CUSTOMER, "customer.email").await, None);
}

/// Review M2: the idle pass's fact merging, cut down to its duplicate rule (evolution's
/// `consolidate_facts` step 3): in every scope, a current fact whose key equals another's once
/// `.` and `_` are dropped, and whose value agrees, is forgotten in favour of the first by key.
struct MergeSquashed {
    ran: Arc<tokio::sync::Notify>,
    runs: Arc<std::sync::atomic::AtomicU32>,
}

#[async_trait::async_trait]
impl Consolidator for MergeSquashed {
    async fn run(&self, store: &dyn MemoryStore) -> Result<(), StoreError> {
        for scope in store.scopes().await? {
            let mut live = store.facts(&scope, "").await?;
            live.sort_by(|a, b| a.key.cmp(&b.key));
            let mut kept: Vec<(String, serde_json::Value)> = Vec::new();
            for f in live {
                let squashed = f.key.replace(['.', '_'], "");
                if kept.iter().any(|(k, v)| *k == squashed && *v == f.value) {
                    store.forget_fact(&scope, &f.key, Timestamp(42)).await?;
                } else {
                    kept.push((squashed, f.value));
                }
            }
        }
        self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.ran.notify_one();
        Ok(())
    }
}

/// Hands out one message, then closes once the consolidator has run (or the deadline passed).
struct OneThenAfterPass {
    message: Mutex<Option<Incoming>>,
    ran: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl Channel for OneThenAfterPass {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        if let Some(m) = self.message.lock().unwrap().take() {
            return Ok(m);
        }
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), self.ran.notified()).await;
        Err(ChannelError::Closed)
    }
    async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

/// Review M2: the dispatcher's idle pass consolidates the store itself, not the per-turn view
/// that mixes a conversation's facts with its customer's. c2's `order.number` and the customer's
/// `order_number` are equal once squashed and hold the same value; through the view, merging them
/// forgets one in the wrong scope.
#[tokio::test]
async fn the_idle_pass_keeps_a_conversations_and_its_customers_squash_equal_facts() {
    let store = Arc::new(Recording {
        inner: InMemoryStore::new(),
        calls: Mutex::default(),
    });
    let steps = Arc::new(Mutex::new(VecDeque::new()));
    let ran = Arc::new(tokio::sync::Notify::new());
    let runs = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(Script {
        steps: steps.clone(),
        shown: Shown::default(),
    }));
    b.set_memory(store.clone());
    b.set_channel(Box::new(OneThenAfterPass {
        message: Mutex::new(Some(Incoming::text(SessionId(C2.into()), "thanks".into()))),
        ran: ran.clone(),
    }));
    b.set_consolidator(Box::new(MergeSquashed {
        ran: ran.clone(),
        runs: runs.clone(),
    }));
    for name in ["request_return", "book_pickup", "cancel_pickup"] {
        b.add_tool(tool(name));
    }
    let cfg = EngineConfig {
        flows: Some(Arc::new(FlowSet::new(vec![returns(), pickup()]).unwrap())),
        flow_classifier: Some(Arc::new(Sure(Arc::new(Mutex::new("returns".into()))))),
        chat_elements: true,
        scope_for: Arc::new(scope_as_3b),
        idle_after: Some(std::time::Duration::from_millis(20)),
        ..EngineConfig::default()
    };
    let engine = Engine::with_clock(b.build().unwrap(), cfg, Box::new(|| Timestamp(42)));
    // A turn in c2 teaches the engine its route to the customer.
    steps.lock().unwrap().push_back((
        "remember_fact".into(),
        json!({"key": "order.number", "value": "A-1"}),
    ));
    engine
        .run_turn_full(Incoming::text(SessionId(C2.into()), "order A-1".into()))
        .await
        .unwrap();
    // Then the customer's, under the underscore spelling: written after c2's, as `remember_fact`
    // would otherwise have matched it to the existing spelling.
    store
        .inner
        .put_fact(Fact {
            key: "order_number".into(),
            value: json!("A-1"),
            confidence: 1.0,
            last_validated: Timestamp(42),
            prov: Provenance::Constant,
            scope: CUSTOMER.into(),
            valid_from: Timestamp(42),
            ..Default::default()
        })
        .await
        .unwrap();
    let stored = |scope: &'static str, key: &'static str| {
        let store = store.clone();
        async move {
            store
                .inner
                .facts(scope, "")
                .await
                .unwrap()
                .into_iter()
                .find(|f| f.key == key)
                .map(|f| f.value)
        }
    };
    assert_eq!(stored(CUSTOMER, "order_number").await, Some(json!("A-1")));
    assert_eq!(stored(C2, "order.number").await, Some(json!("A-1")));
    let forgets_before = forget_calls(&store);
    engine.run().await.unwrap();
    assert_eq!(
        runs.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the idle pass ran"
    );
    assert_eq!(stored(CUSTOMER, "order_number").await, Some(json!("A-1")));
    assert_eq!(stored(C2, "order.number").await, Some(json!("A-1")));
    assert_eq!(forget_calls(&store), forgets_before, "nothing was merged");
}

fn forget_calls(store: &Recording) -> usize {
    store
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|c| c.starts_with("forget_fact"))
        .count()
}
