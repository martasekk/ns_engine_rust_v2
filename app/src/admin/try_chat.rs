//! The Flows page's test chat: the operator types as a customer and watches one flow drive real engine
//! turns against a made-up shop. Each chat has its own in-memory store and its own copy of the sample
//! shop, and the sample shop's three tools are the only tools it has. It never builds the company's
//! configured tools, so it cannot reach a real shop or anything else the config names. The model is
//! the company's emitter (`config.toml` with `tenants/<id>.toml` over it) when the page names a
//! company with `?company=`, and the base config's otherwise.
//!
//! The flow is the one the page sends with each request, saved or not, so an edit can be tried before
//! it is saved.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use nschannel_http::http::{Request, Response};
use nscomponents_std::sample_shop::{SampleShop, SAMPLE_TOOL_NAMES};
use nscore::flow::{FlowDef, Guard};
use nscore::{
    Channel, ChannelError, Emitter, EventKind, Fact, HarnessBuilder, Incoming, MemoryStore,
    SchemaProfile, SessionId, Timestamp, ToolOutcome, Trust,
};
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};

use crate::config::{AppConfig, Role};

/// The sample company the model speaks for. Made up, like everything it can look up.
const PERSONA: &str = "You are the customer-support assistant of Zrnko, a small online coffee shop in \
Brno (a made-up company used for testing). You help customers with their orders and returns. Use the \
shop's tools to look things up; never invent an order, a status or a tracking number. Answer in the \
language the customer writes in, briefly and kindly.";

const SAMPLE_FLOWS: [(&str, &str); 2] = [
    (
        "order_status",
        include_str!("sample_flows/order_status.json"),
    ),
    ("returns", include_str!("sample_flows/returns.json")),
];

/// More open chats than this and the oldest are dropped: each holds a store and a shop in memory.
const MAX_CHATS: usize = 16;

/// The model a turn runs on, and what the page shows about it.
pub(crate) struct Model {
    pub emitter: Box<dyn Emitter>,
    pub schema_profile: SchemaProfile,
    pub describe: String,
}

/// Builds the model from the config it is handed (the company's, or the base one).
type ModelFactory = Arc<dyn Fn(AppConfig) -> Result<Model, TryError> + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub(crate) enum TryError {
    #[error("{0}")]
    BadRequest(String),
    #[error("the flow has errors")]
    InvalidFlow(Vec<String>),
    #[error("no model for the test chat: {0}")]
    Model(String),
    #[error("the turn failed: {0}")]
    Engine(String),
    #[error("the chat's memory: {0}")]
    Store(String),
}

impl TryError {
    fn response(&self) -> Response {
        match self {
            TryError::BadRequest(detail) => super::bad_request(detail.clone()),
            TryError::InvalidFlow(errors) => Response::json(
                422,
                &serde_json::json!({ "error": self.to_string(), "errors": errors }),
            ),
            // The page shows `error` like any other refusal; a missing key is the operator's to fix.
            TryError::Model(_) => {
                Response::json(503, &serde_json::json!({ "error": self.to_string() }))
            }
            TryError::Engine(_) | TryError::Store(_) => {
                Response::json(500, &serde_json::json!({ "error": self.to_string() }))
            }
        }
    }
}

struct Chat {
    store: Arc<InMemoryStore>,
    shop: SampleShop,
    // tokio Mutex held across the whole turn on purpose: it serializes the turns of this one chat,
    // so two quick sends cannot run two turns over the same store at once.
    turn: tokio::sync::Mutex<()>,
    born: u64,
}

pub(crate) struct Chats {
    // Held only to look up, insert or remove a chat, never across a turn.
    open: tokio::sync::Mutex<HashMap<String, Arc<Chat>>>,
    model: ModelFactory,
    counter: std::sync::atomic::AtomicU64,
}

impl Default for Chats {
    fn default() -> Self {
        Self::with_model(Arc::new(configured_model))
    }
}

impl Chats {
    pub(crate) fn with_model(model: ModelFactory) -> Self {
        Self {
            open: tokio::sync::Mutex::new(HashMap::new()),
            model,
            counter: std::sync::atomic::AtomicU64::new(0),
        }
    }

    async fn chat(&self, id: &str) -> Arc<Chat> {
        let mut open = self.open.lock().await;
        if let Some(chat) = open.get(id) {
            return chat.clone();
        }
        if open.len() >= MAX_CHATS {
            if let Some(oldest) = open
                .iter()
                .min_by_key(|(_, c)| c.born)
                .map(|(k, _)| k.clone())
            {
                open.remove(&oldest);
            }
        }
        let chat = Arc::new(Chat {
            store: Arc::new(InMemoryStore::new()),
            shop: SampleShop::new(),
            turn: tokio::sync::Mutex::new(()),
            born: self
                .counter
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        });
        open.insert(id.to_string(), chat.clone());
        chat
    }
}

/// The config a test chat's model comes from: `config.toml` in the admin's folder, with the company's
/// overlay laid over it when one is named. The company's library is not resolved, so a company whose
/// flows keep it from starting can still be tried here.
fn model_config(root: &Path, company: Option<&str>) -> Result<AppConfig, TryError> {
    // A folder with no config.toml runs on the defaults, as `ns-app` itself does.
    let text = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    match company {
        None => AppConfig::parse(&text).map_err(|e| TryError::Model(format!("config.toml: {e}"))),
        Some(id) => crate::tenant::company_config(&text, root, id)
            .map_err(|e| TryError::Model(e.to_string())),
    }
}

/// The emitter `cfg` names, with the same overrides `main` applies.
fn configured_model(mut cfg: AppConfig) -> Result<Model, TryError> {
    cfg.llm.apply_overrides(
        crate::env_override("NS_PROVIDER"),
        crate::env_override("NS_MODEL"),
    );
    let target = cfg.llm.role(Role::Emitter).map_err(TryError::Model)?;
    let key = target.key().ok_or_else(|| {
        TryError::Model(format!(
            "{} is not set, so the emitter's provider cannot be called. Set it in Settings, or pick a \
             local provider there.",
            target.api_key_env
        ))
    })?;
    let schema_profile = cfg.llm.schema_profile().map_err(TryError::Model)?;
    let (shape, _) = cfg
        .llm
        .shape(target.role, &target.model, nsllm::emitter::default_shape())
        .map_err(TryError::Model)?;
    let transport = Arc::new(nsllm::transport::ReqwestTransport::new());
    let client = crate::client_for(&target, transport, &key, None);
    Ok(Model {
        emitter: Box::new(
            nsllm::emitter::CloudEmitter::new(client, target.model.clone()).with_shape(shape),
        ),
        schema_profile,
        describe: target.describe(),
    })
}

/// The test chat's endpoints, or None when the request is not one of them. Called after the token check.
pub(super) async fn route(admin: &super::Admin, request: &Request) -> Option<Response> {
    if request.method != "POST" || !request.path().starts_with("/api/try/") {
        return None;
    }
    // The company the editor is open for, refused here when it is not one (flow-switching plan, FS-1).
    let flow_root = match super::flow_root(admin, request) {
        Ok(root) => root,
        Err(refused) => return Some(refused),
    };
    let company = request.query("company");
    let result = match request.path() {
        "/api/try/turn" => turn(admin, company.as_deref(), &request.body).await,
        "/api/try/state" => state(admin, &request.body).await,
        "/api/try/reset" => reset(admin, &request.body).await,
        "/api/try/shop" => shop(admin, &request.body).await,
        "/api/try/seed" => seed(&flow_root),
        _ => return None,
    };
    Some(match result {
        Ok(value) => Response::json(200, &value),
        Err(e) => e.response(),
    })
}

fn body(bytes: &[u8]) -> Result<serde_json::Value, TryError> {
    serde_json::from_slice(bytes)
        .map_err(|e| TryError::BadRequest(format!("the body is not JSON: {e}")))
}

/// The chat id the page made up: letters, digits, `-` and `_`, at most 40.
fn chat_id(body: &serde_json::Value) -> Result<String, TryError> {
    let id = body.get("chat").and_then(|v| v.as_str()).unwrap_or("");
    let ok = !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    if ok {
        Ok(id.to_string())
    } else {
        Err(TryError::BadRequest(
            "`chat` must be 1-40 letters, digits, - or _".into(),
        ))
    }
}

/// The flow the page sent, refused when it would not save.
fn flow_of(body: &serde_json::Value) -> Result<FlowDef, TryError> {
    let raw = body
        .get("flow")
        .cloned()
        .ok_or_else(|| TryError::BadRequest("`flow` is missing".into()))?;
    let flow: FlowDef = serde_json::from_value(raw)
        .map_err(|e| TryError::InvalidFlow(vec![format!("the flow does not read: {e}")]))?;
    let errors: Vec<String> = flow.validate().iter().map(|e| e.to_string()).collect();
    if errors.is_empty() {
        Ok(flow)
    } else {
        Err(TryError::InvalidFlow(errors))
    }
}

fn session_of(chat: &str) -> SessionId {
    SessionId(format!("try-{chat}"))
}

/// The fact scope of a chat: its session id, as `serve` scopes facts per session.
fn scope_of(session: &SessionId) -> String {
    session.0.clone()
}

fn now() -> Timestamp {
    Timestamp(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    )
}

fn guard_text(guard: &Guard) -> String {
    match guard {
        Guard::Always => "always".into(),
        Guard::Never => "never".into(),
        Guard::RolesFilled(roles) => format!("when {} filled", roles.join(" and ")),
        Guard::RoleMissing(role) => format!("while {role} is missing"),
        Guard::IntentIs(intent) => format!("intent {intent} (never holds in v2)"),
    }
}

/// What the flow makes of the chat's memory right now: each detail and its value, which actions'
/// gates hold, the tools that leaves offered and the guidance line the engine would add.
async fn flow_state(
    store: &dyn MemoryStore,
    scope: &str,
    flow: &FlowDef,
) -> Result<serde_json::Value, TryError> {
    let facts = store
        .facts(scope, "")
        .await
        .map_err(|e| TryError::Store(e.to_string()))?;
    let filled: BTreeSet<String> = facts.iter().map(|f| f.key.clone()).collect();
    let value_of = |slot: &str| {
        facts
            .iter()
            .find(|f| f.key == slot)
            .map(|f| match &f.value {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
    };
    let slots: Vec<serde_json::Value> = flow
        .roles
        .iter()
        .map(|(role, slot)| {
            serde_json::json!({
                "role": role,
                "slot": slot,
                "required": flow.required_roles.contains(role),
                "value": value_of(slot),
            })
        })
        .collect();
    let actions: Vec<serde_json::Value> = flow
        .actions
        .iter()
        .map(|a| {
            serde_json::json!({
                "name": a.name,
                "component": a.component,
                "when": guard_text(&a.when),
                "holds": flow.guard_holds(&a.when, &filled, None),
                "in_sample_shop": SAMPLE_TOOL_NAMES.contains(&a.component.as_str()),
            })
        })
        .collect();
    let offer = flow.offer(&filled);
    let other_facts: Vec<serde_json::Value> = facts
        .iter()
        .filter(|f| !flow.roles.values().any(|s| s == &f.key))
        .map(|f| serde_json::json!({ "key": f.key, "value": f.value }))
        .collect();
    Ok(serde_json::json!({
        "slots": slots,
        "actions": actions,
        "offered": offer.tools.iter().collect::<Vec<_>>(),
        "missing": offer.missing,
        "note": flow.note(&offer),
        "other_facts": other_facts,
    }))
}

struct NoChannel;

#[async_trait::async_trait]
impl Channel for NoChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        Err(ChannelError::Closed)
    }
    async fn send(&self, _session: &SessionId, _text: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

fn engine_for(chat: &Chat, flow: &FlowDef, model: Model) -> Result<Engine, TryError> {
    let mut b = HarnessBuilder::new();
    b.set_emitter(model.emitter);
    b.set_memory(chat.store.clone());
    b.set_channel(Box::new(NoChannel));
    b.set_consolidator(Box::new(NoopConsolidator));
    for tool in chat.shop.tools() {
        b.add_tool(tool);
    }
    let parts = b.build().map_err(|e| TryError::Engine(e.to_string()))?;
    let cfg = EngineConfig {
        persona: PERSONA.to_string(),
        scope_for: Arc::new(scope_of),
        schema_profile: model.schema_profile,
        flow: Some(Arc::new(flow.clone())),
        ..EngineConfig::default()
    };
    Ok(Engine::new(parts, cfg))
}

fn short(value: &serde_json::Value) -> String {
    let text = value.to_string();
    if text.chars().count() > 300 {
        format!("{}…", text.chars().take(300).collect::<String>())
    } else {
        text
    }
}

/// One line per thing the engine did in `turn`, in order, for the page's trace.
fn steps(events: &[nscore::Event], turn: u32) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for event in events.iter().filter(|e| e.turn == turn) {
        let (kind, text) = match &event.kind {
            EventKind::UserSaid { .. } | EventKind::Replied { .. } => continue,
            EventKind::Proposed { proposal } => (
                "proposed",
                format!(
                    "{} {} — {}",
                    proposal.action,
                    short(&proposal.args),
                    proposal.rationale
                ),
            ),
            EventKind::Rejected { reason, .. } => ("rejected", format!("{reason:?}")),
            EventKind::ToolCalled { action, args } => {
                let args: serde_json::Map<String, serde_json::Value> = args
                    .iter()
                    .map(|(k, v)| (k.clone(), v.value.clone()))
                    .collect();
                (
                    "called",
                    format!("{action} {}", short(&serde_json::Value::Object(args))),
                )
            }
            EventKind::ToolReturned { outcome, .. } => match outcome {
                ToolOutcome::Ok { output } => ("returned", output.summary.clone()),
                ToolOutcome::Err { kind, detail } => ("failed", format!("{kind}: {detail}")),
            },
            EventKind::PendingConfirmation { staged, .. } => (
                "confirm",
                match staged {
                    Some(s) => format!("waiting for the customer to confirm: {}", s.description),
                    None => "waiting for the customer to confirm".to_string(),
                },
            ),
            EventKind::Confirmed { .. } => ("confirmed", "the customer confirmed".to_string()),
            EventKind::Said { text } => ("said", text.clone()),
            EventKind::ReplyFailed { detail } => ("reply_failed", detail.clone()),
            other => {
                // Bookkeeping events (model calls, grading, summaries): named, not spelled out.
                let name = serde_json::to_value(other)
                    .ok()
                    .and_then(|v| match v {
                        serde_json::Value::Object(m) => m.keys().next().cloned(),
                        serde_json::Value::String(s) => Some(s),
                        _ => None,
                    })
                    .unwrap_or_else(|| "event".into());
                ("other", name)
            }
        };
        out.push(serde_json::json!({ "kind": kind, "text": text }));
    }
    out
}

async fn turn(
    admin: &super::Admin,
    company: Option<&str>,
    bytes: &[u8],
) -> Result<serde_json::Value, TryError> {
    let body = body(bytes)?;
    let id = chat_id(&body)?;
    let flow = flow_of(&body)?;
    let text = body
        .get("text")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .ok_or_else(|| TryError::BadRequest("`text` is empty".into()))?
        .to_string();
    let model = (admin.chats.model)(model_config(&admin.root, company)?)?;
    let describe = model.describe.clone();
    let chat = admin.chats.chat(&id).await;
    // tokio Mutex held across the turn's awaits on purpose: it serializes this one chat's turns.
    let _serial = chat.turn.lock().await;
    let session = session_of(&id);
    let scope = scope_of(&session);
    let before = flow_state(chat.store.as_ref(), &scope, &flow).await?;
    let engine = engine_for(&chat, &flow, model)?;
    let reply = engine
        .run_turn(Incoming {
            session: session.clone(),
            text,
        })
        .await
        .map_err(|e| TryError::Engine(e.to_string()))?;
    let events = chat
        .store
        .load(&session)
        .await
        .map_err(|e| TryError::Store(e.to_string()))?;
    let turn = events.iter().map(|e| e.turn).max().unwrap_or(0);
    let after = flow_state(chat.store.as_ref(), &scope, &flow).await?;
    Ok(serde_json::json!({
        "reply": reply,
        "turn": turn,
        "model": describe,
        "before": before,
        "after": after,
        "steps": steps(&events, turn),
    }))
}

/// The flow's view of the chat, and optionally one detail set or cleared by hand first (no model call).
async fn state(admin: &super::Admin, bytes: &[u8]) -> Result<serde_json::Value, TryError> {
    let body = body(bytes)?;
    let id = chat_id(&body)?;
    let flow = flow_of(&body)?;
    let chat = admin.chats.chat(&id).await;
    // tokio Mutex held across the store's awaits on purpose: a hand edit never lands mid-turn.
    let _serial = chat.turn.lock().await;
    let scope = scope_of(&session_of(&id));
    if let Some(set) = body.get("set") {
        let key = set
            .get("key")
            .and_then(|v| v.as_str())
            .filter(|k| flow.roles.values().any(|s| s == k))
            .ok_or_else(|| {
                TryError::BadRequest("`set.key` must be one of the flow's fact keys".into())
            })?;
        match set.get("value").and_then(|v| v.as_str()).map(str::trim) {
            Some(value) if !value.is_empty() => chat
                .store
                .put_fact(Fact {
                    key: key.to_string(),
                    value: serde_json::Value::String(value.to_string()),
                    confidence: 1.0,
                    scope: scope.clone(),
                    trust: Trust::User,
                    valid_from: now(),
                    ..Fact::default()
                })
                .await
                .map_err(|e| TryError::Store(e.to_string()))?,
            _ => {
                chat.store
                    .forget_fact(&scope, key, now())
                    .await
                    .map_err(|e| TryError::Store(e.to_string()))?;
            }
        }
    }
    flow_state(chat.store.as_ref(), &scope, &flow).await
}

async fn reset(admin: &super::Admin, bytes: &[u8]) -> Result<serde_json::Value, TryError> {
    let id = chat_id(&body(bytes)?)?;
    let dropped = admin.chats.open.lock().await.remove(&id).is_some();
    Ok(serde_json::json!({ "reset": id, "had_history": dropped }))
}

async fn shop(admin: &super::Admin, bytes: &[u8]) -> Result<serde_json::Value, TryError> {
    let id = chat_id(&body(bytes)?)?;
    Ok(admin.chats.chat(&id).await.shop.snapshot())
}

/// Writes the sample flows that are not there yet. Never touches an existing flow.
fn seed(root: &Path) -> Result<serde_json::Value, TryError> {
    let mut written = Vec::new();
    let mut kept = Vec::new();
    for (id, text) in SAMPLE_FLOWS {
        let flow: FlowDef = serde_json::from_str(text)
            .map_err(|e| TryError::Engine(format!("sample flow {id}: {e}")))?;
        let existing = crate::flowlib::versions(root, id).map_err(TryError::Store)?;
        if existing.is_empty() {
            crate::flowlib::put(root, &flow).map_err(TryError::Store)?;
            written.push(id);
        } else {
            kept.push(id);
        }
    }
    Ok(serde_json::json!({ "written": written, "kept": kept }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nscore::Proposal;
    use nsengine::script::ScriptedEmitter;

    fn scripted(proposals: Vec<Proposal>) -> ModelFactory {
        let proposals = Arc::new(std::sync::Mutex::new(Some(proposals)));
        Arc::new(move |_cfg: AppConfig| {
            let next = proposals.lock().unwrap().take().unwrap_or_default();
            Ok(Model {
                emitter: Box::new(ScriptedEmitter::new(next)),
                schema_profile: SchemaProfile::default(),
                describe: "scripted".into(),
            })
        })
    }

    /// FS-1. The test chat runs on the company's model: the base config with the company's overlay.
    #[test]
    fn the_test_chat_model_is_the_company_s() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[llm.emitter]\nmodel = \"base-model\"\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("tenants")).unwrap();
        std::fs::write(
            dir.path().join("tenants").join("acme.toml"),
            "[llm.emitter]\nmodel = \"acme-model\"\n",
        )
        .unwrap();
        let model_of = |company: Option<&str>| {
            let cfg = model_config(dir.path(), company).expect("a config");
            cfg.llm.role(Role::Emitter).expect("an emitter").model
        };
        assert_eq!(model_of(Some("acme")), "acme-model");
        assert_eq!(model_of(None), "base-model");
    }

    fn admin(root: &Path, model: ModelFactory) -> Arc<super::super::Admin> {
        Arc::new(super::super::Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            chats: Chats::with_model(model),
        })
    }

    fn request(path: &str, token: Option<&str>, body: &serde_json::Value) -> Request {
        Request {
            method: "POST".into(),
            target: path.into(),
            headers: token
                .map(|t| vec![("authorization".into(), format!("Bearer {t}"))])
                .unwrap_or_default(),
            body: body.to_string().into_bytes(),
            keep_alive: false,
        }
    }

    async fn post(
        admin: &Arc<super::super::Admin>,
        path: &str,
        body: serde_json::Value,
    ) -> Response {
        super::super::route(admin, &request(path, Some("the-token"), &body)).await
    }

    fn json_of(response: &Response) -> serde_json::Value {
        serde_json::from_slice(&response.body).unwrap()
    }

    fn order_flow() -> serde_json::Value {
        serde_json::from_str(SAMPLE_FLOWS[0].1).unwrap()
    }

    fn remember(key: &str, value: &str) -> Proposal {
        Proposal {
            rationale: "the customer gave it".into(),
            action: "remember_fact".into(),
            args: serde_json::json!({ "key": key, "value": value }),
        }
    }

    #[test]
    fn the_sample_flows_read_and_validate_and_name_only_sample_tools() {
        for (id, text) in SAMPLE_FLOWS {
            let flow: FlowDef = serde_json::from_str(text).unwrap();
            assert_eq!(flow.id, id);
            assert!(flow.validate().is_empty(), "{id}: {:?}", flow.validate());
            for action in &flow.actions {
                assert!(
                    SAMPLE_TOOL_NAMES.contains(&action.component.as_str()),
                    "{id}: {}",
                    action.component
                );
            }
        }
    }

    #[tokio::test]
    async fn the_test_chat_needs_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let body = serde_json::json!({ "chat": "a", "flow": order_flow(), "text": "hi" });
        let response = super::super::route(&admin, &request("/api/try/turn", None, &body)).await;
        assert_eq!(response.status, 401);
    }

    #[tokio::test]
    async fn a_turn_shows_the_detail_remembered_and_the_tool_it_unlocks_next_turn() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(
            dir.path(),
            scripted(vec![remember(
                "customer.email",
                "jana.novakova@example.com",
            )]),
        );
        let response = post(
            &admin,
            "/api/try/turn",
            serde_json::json!({ "chat": "c1", "flow": order_flow(), "text": "I'm jana.novakova@example.com" }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        let out = json_of(&response);
        assert_eq!(out["before"]["offered"], serde_json::json!([]));
        assert_eq!(
            out["before"]["missing"],
            serde_json::json!(["email", "order_number"])
        );
        assert_eq!(
            out["after"]["offered"],
            serde_json::json!(["find_customer"])
        );
        assert_eq!(out["after"]["missing"], serde_json::json!(["order_number"]));
        let email = out["after"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == "email")
            .unwrap()
            .clone();
        assert_eq!(email["value"], "jana.novakova@example.com");
        let steps = out["steps"].as_array().unwrap();
        assert!(
            steps.iter().any(|s| s["kind"] == "called"
                && s["text"].as_str().unwrap().starts_with("remember_fact")),
            "{steps:?}"
        );
        assert!(out["after"]["note"]
            .as_str()
            .unwrap()
            .contains("order_number (key order.number)"));
    }

    #[tokio::test]
    async fn setting_a_detail_by_hand_opens_the_gate_without_a_model() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(
            dir.path(),
            Arc::new(|_cfg: AppConfig| -> Result<Model, TryError> {
                Err(TryError::Model("none".into()))
            }),
        );
        let flow = order_flow();
        for (key, value) in [
            ("customer.email", "petr.dvorak@example.com"),
            ("order.number", "ZR-1003"),
        ] {
            let response = post(
                &admin,
                "/api/try/state",
                serde_json::json!({ "chat": "m", "flow": flow, "set": { "key": key, "value": value } }),
            )
            .await;
            assert_eq!(response.status, 200);
        }
        let out = json_of(
            &post(
                &admin,
                "/api/try/state",
                serde_json::json!({ "chat": "m", "flow": flow }),
            )
            .await,
        );
        assert_eq!(
            out["offered"],
            serde_json::json!(["find_customer", "order_status"])
        );
        assert_eq!(out["missing"], serde_json::json!([]));
        assert!(out["note"].is_null());
        assert!(out["actions"]
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["holds"] == true));

        let cleared = json_of(
            &post(
                &admin,
                "/api/try/state",
                serde_json::json!({ "chat": "m", "flow": flow, "set": { "key": "order.number", "value": null } }),
            )
            .await,
        );
        assert_eq!(cleared["offered"], serde_json::json!(["find_customer"]));
        assert_eq!(cleared["missing"], serde_json::json!(["order_number"]));
    }

    #[tokio::test]
    async fn a_key_the_flow_does_not_name_cannot_be_set_by_hand() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let response = post(
            &admin,
            "/api/try/state",
            serde_json::json!({ "chat": "m", "flow": order_flow(), "set": { "key": "admin.password", "value": "x" } }),
        )
        .await;
        assert_eq!(response.status, 400);
    }

    #[tokio::test]
    async fn an_invalid_flow_is_refused_with_its_errors() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let mut flow = order_flow();
        flow["required_roles"] = serde_json::json!(["nobody"]);
        let response = post(
            &admin,
            "/api/try/turn",
            serde_json::json!({ "chat": "x", "flow": flow, "text": "hi" }),
        )
        .await;
        assert_eq!(response.status, 422);
        let out = json_of(&response);
        assert!(
            out["errors"][0].as_str().unwrap().contains("nobody"),
            "{out}"
        );
    }

    #[tokio::test]
    async fn no_model_is_said_plainly() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(
            dir.path(),
            Arc::new(|_cfg: AppConfig| -> Result<Model, TryError> {
                Err(TryError::Model("OPENROUTER_API_KEY is not set".into()))
            }),
        );
        let response = post(
            &admin,
            "/api/try/turn",
            serde_json::json!({ "chat": "x", "flow": order_flow(), "text": "hi" }),
        )
        .await;
        assert_eq!(response.status, 503);
        assert!(json_of(&response)["error"]
            .as_str()
            .unwrap()
            .contains("OPENROUTER_API_KEY"));
    }

    #[tokio::test]
    async fn a_bad_chat_id_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let response = post(
            &admin,
            "/api/try/reset",
            serde_json::json!({ "chat": "../x" }),
        )
        .await;
        assert_eq!(response.status, 400);
    }

    #[tokio::test]
    async fn reset_forgets_what_the_chat_remembered() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let flow = order_flow();
        post(
            &admin,
            "/api/try/state",
            serde_json::json!({ "chat": "r", "flow": flow, "set": { "key": "customer.email", "value": "a@example.com" } }),
        )
        .await;
        let reset =
            json_of(&post(&admin, "/api/try/reset", serde_json::json!({ "chat": "r" })).await);
        assert_eq!(reset["had_history"], true);
        let out = json_of(
            &post(
                &admin,
                "/api/try/state",
                serde_json::json!({ "chat": "r", "flow": flow }),
            )
            .await,
        );
        assert_eq!(out["missing"], serde_json::json!(["email", "order_number"]));
    }

    #[tokio::test]
    async fn seeding_writes_the_sample_flows_once_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let first = json_of(&post(&admin, "/api/try/seed", serde_json::json!({})).await);
        assert_eq!(
            first["written"],
            serde_json::json!(["order_status", "returns"])
        );
        let second = json_of(&post(&admin, "/api/try/seed", serde_json::json!({})).await);
        assert_eq!(second["written"], serde_json::json!([]));
        assert_eq!(
            second["kept"],
            serde_json::json!(["order_status", "returns"])
        );
        assert_eq!(
            crate::flowlib::versions(dir.path(), "returns").unwrap(),
            vec![1]
        );
    }

    #[tokio::test]
    async fn the_shop_snapshot_is_made_up_data() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let out = json_of(&post(&admin, "/api/try/shop", serde_json::json!({ "chat": "s" })).await);
        assert_eq!(out["customers"].as_array().unwrap().len(), 4);
        assert_eq!(out["orders"].as_array().unwrap().len(), 6);
    }
}
