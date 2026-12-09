//! The Flows page's test chat: the operator types as a customer and watches one flow drive real engine
//! turns against a made-up shop. Each chat has its own in-memory store and its own copy of the sample
//! shop, and the sample shop's three tools are the only tools it has. It never builds a bot's
//! configured tools, so it cannot reach a real shop or anything else the config names. The model is
//! the bot's emitter (the bot's own config over `config.toml`, as `bots::bot_app` builds it) when
//! the page names a bot with `?bot=`, and config.toml's otherwise.
//!
//! The flow is the one the page sends with each request, saved or not, so an edit can be tried before
//! it is saved.
//!
//! Elements are on here whatever the bot's `[chat] elements` says (chat-elements plan, C-D10):
//! a reply's buttons and forms come back as `elements`, in the web chat's wire shape, and the page
//! answers one with `answer`, as the web chat does. The labels are the bot's.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use nschannel_http::http::{Request, Response};
use nscomponents_std::sample_shop::{SampleShop, SAMPLE_TOOL_NAMES};
use nscore::chat::{Answer, Element, ElementId, Given, Input, Labels, Purpose, Shape};
use nscore::flow::{FlowDef, FlowSet, Guard, PAUSE_TURNS};
use nscore::TurnClassifier;
use nscore::{
    Channel, ChannelError, Emitter, EventKind, Fact, HarnessBuilder, Incoming, MemoryStore,
    SchemaProfile, SessionId, Timestamp, ToolOutcome, Trust,
};
use nsengine::store::{InMemoryStore, NoopConsolidator};
use nsengine::turn::{Engine, EngineConfig};

use crate::config::AppConfig;

/// The sample shop the model speaks for. Made up, like everything it can look up.
const PERSONA: &str = "You are the customer-support assistant of Zrnko, a small online coffee shop in \
Brno (a made-up bot used for testing). You help customers with their orders and returns. Use the \
shop's tools to look things up; never invent an order, a status or a tracking number. Answer in the \
language the customer writes in, briefly and kindly.";

const SAMPLE_FLOWS: [(&str, &str); 4] = [
    (
        "order_status",
        include_str!("sample_flows/order_status.json"),
    ),
    ("returns", include_str!("sample_flows/returns.json")),
    (
        "arrange_pickup",
        include_str!("sample_flows/arrange_pickup.json"),
    ),
    ("triage", include_str!("sample_flows/triage.json")),
];

/// More open chats than this and the oldest are dropped: each holds a store and a shop in memory.
const MAX_CHATS: usize = 16;

/// The model a turn runs on, and what the page shows about it.
pub struct Model {
    /// The emitter the turn's engine calls.
    pub emitter: Box<dyn Emitter>,
    /// The tool-schema profile of that emitter's provider.
    pub schema_profile: SchemaProfile,
    /// The model as the page names it (`provider/model`).
    pub describe: String,
}

/// What the test chat needs the binary to build (one-process plan, 3d and Q6): the engine a turn
/// runs on, whose model takes the binary's client plumbing and the process environment, and the
/// classifier its flows are switched by. `ns-app` implements it; the page calls it per turn.
#[async_trait::async_trait]
pub trait TryChatEngines: Send + Sync {
    /// The classifier a chat's turns are switched by, or `None` to keep a set of several flows
    /// general. Asked per turn, so a key set in the vault while the editor is open counts.
    fn classifier(&self) -> Option<Arc<dyn TurnClassifier>>;

    /// The engine one turn of `chat` runs on: the model [`TryChat::config`] names, handed to
    /// [`TryChat::engine`]. A model that cannot be made is [`TryError::Model`], before the chat is
    /// opened.
    async fn build(&self, chat: TryChat<'_>) -> Result<TryEngine, TryError>;
}

/// What the page has ready for one test-chat turn: the config its model comes from (the bot's, or
/// config.toml's), the flows it runs, its classifier and its labels. The chat itself (its store and
/// its sample shop) is opened by [`TryChat::engine`].
pub struct TryChat<'a> {
    chats: &'a Chats,
    id: String,
    config: AppConfig,
    flows: &'a FlowSet,
    classifier: Option<Arc<dyn TurnClassifier>>,
    labels: Labels,
}

impl TryChat<'_> {
    /// The config the turn's model comes from: `config.toml`, or the bot's own config over it
    /// (`bots::bot_app`), overrides not yet applied.
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// Opens the chat and builds the engine its turn runs on, with `model`: the sample shop's tools
    /// only, the chat's own memory, and elements on.
    pub async fn engine(self, model: Model) -> Result<TryEngine, TryError> {
        let describe = model.describe.clone();
        let chat = self.chats.chat(&self.id).await;
        let engine = engine_for(&chat, self.flows, model, self.classifier, self.labels)?;
        Ok(TryEngine {
            engine,
            describe,
            chat,
        })
    }
}

/// A test chat's engine, built by [`TryChat::engine`], with the chat it runs over.
pub struct TryEngine {
    engine: Engine,
    describe: String,
    chat: Arc<Chat>,
}

/// Builds the model from the config it is handed (the bot's, or the base one).
#[cfg(test)]
type ModelFactory = Arc<dyn Fn(AppConfig) -> Result<Model, TryError> + Send + Sync>;

/// The classifier a chat's turns are switched by, or `None` to keep a set of several flows general.
#[cfg(test)]
type ClassifierFactory = Arc<dyn Fn() -> Option<Arc<dyn TurnClassifier>> + Send + Sync>;

/// The tests' engines: a model and a classifier from closures.
#[cfg(test)]
struct Factories {
    model: ModelFactory,
    classifier: ClassifierFactory,
}

#[cfg(test)]
#[async_trait::async_trait]
impl TryChatEngines for Factories {
    fn classifier(&self) -> Option<Arc<dyn TurnClassifier>> {
        (self.classifier)()
    }

    async fn build(&self, chat: TryChat<'_>) -> Result<TryEngine, TryError> {
        let model = (self.model)(chat.config().clone())?;
        chat.engine(model).await
    }
}

/// The tests' engines with another classifier: `inner` builds, `classifier` switches.
#[cfg(test)]
struct Classified {
    inner: Arc<dyn TryChatEngines>,
    classifier: ClassifierFactory,
}

#[cfg(test)]
#[async_trait::async_trait]
impl TryChatEngines for Classified {
    fn classifier(&self) -> Option<Arc<dyn TurnClassifier>> {
        (self.classifier)()
    }

    async fn build(&self, chat: TryChat<'_>) -> Result<TryEngine, TryError> {
        self.inner.build(chat).await
    }
}

/// Why a test-chat call was refused; each is answered with its own status.
#[derive(Debug, thiserror::Error)]
pub enum TryError {
    /// The request does not read (400).
    #[error("{0}")]
    BadRequest(String),
    /// The flow sent does not validate, with its errors (422).
    #[error("the flow has errors")]
    InvalidFlow(Vec<String>),
    /// No model can be made for the chat, such as a key that is not set (503).
    #[error("no model for the test chat: {0}")]
    Model(String),
    /// The engine could not be built, or its turn failed (500).
    #[error("the turn failed: {0}")]
    Engine(String),
    /// The chat's memory or the flow folder failed (500).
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

/// The open test chats, and what builds their engines.
pub(crate) struct Chats {
    // Held only to look up, insert or remove a chat, never across a turn.
    open: tokio::sync::Mutex<HashMap<String, Arc<Chat>>>,
    engines: Arc<dyn TryChatEngines>,
    counter: std::sync::atomic::AtomicU64,
}

/// The tests' default: no model (a turn is refused as [`TryError::Model`]) and no classifier.
#[cfg(test)]
impl Default for Chats {
    fn default() -> Self {
        Self::with_model(Arc::new(|_cfg: AppConfig| -> Result<Model, TryError> {
            Err(TryError::Model("no model in this test".into()))
        }))
    }
}

impl Chats {
    /// No chat open yet; each turn's engine from `engines`.
    pub(crate) fn new(engines: Arc<dyn TryChatEngines>) -> Self {
        Self {
            open: tokio::sync::Mutex::new(HashMap::new()),
            engines,
            counter: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Chats on `model`, with no classifier: a set of several flows stays general.
    #[cfg(test)]
    pub(crate) fn with_model(model: ModelFactory) -> Self {
        Self::new(Arc::new(Factories {
            model,
            classifier: Arc::new(|| None),
        }))
    }

    /// The same chats' model, switched by `classifier`.
    #[cfg(test)]
    pub(crate) fn with_classifier(self, classifier: ClassifierFactory) -> Self {
        let engines = Arc::new(Classified {
            inner: self.engines.clone(),
            classifier,
        });
        Self { engines, ..self }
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

/// The bot's rest flow (`[library] rest_flow`, flow handoffs plan H-D8), or `None`: the general
/// bot. A config that does not read has none; the model's own read reports that error.
pub(super) fn rest_flow(root: &Path, bot: Option<&str>) -> Option<String> {
    bot.and_then(|c| model_config(root, Some(c)).ok())
        .and_then(|cfg| cfg.library.rest_flow)
        .filter(|id| !id.trim().is_empty())
}

/// The config a test chat's model comes from: `config.toml` in the admin's folder, or, for a named
/// bot, that bot's own config as `bots::bot_app` builds it for `ns-app` (its account, model,
/// `rest_flow` and own sections over Shared's; page plan 3b), refused as `bot_app` refuses it.
/// The bot's library is not resolved, so a bot whose flows keep it from starting can still be
/// tried here.
fn model_config(root: &Path, bot: Option<&str>) -> Result<AppConfig, TryError> {
    // A folder with no config.toml runs on the defaults, as `ns-app` itself does.
    let text = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    let cfg = AppConfig::parse(&text).map_err(|e| TryError::Model(format!("config.toml: {e}")))?;
    let Some(id) = bot else {
        return Ok(cfg);
    };
    let entry = cfg
        .bots
        .iter()
        .find(|b| b.id == id)
        .ok_or_else(|| TryError::Model(format!("config.toml has no [[bots]] entry {id:?}")))?;
    let shared: toml::Table = toml::from_str(&text)
        .map_err(|e: toml::de::Error| TryError::Model(format!("config.toml: {e}")))?;
    crate::bots::bot_app(&shared, entry).map_err(|e| TryError::Model(e.to_string()))
}

/// The test chat's endpoints, or None when the request is not one of them. Called after the token check.
pub(super) async fn route(admin: &Arc<super::Admin>, request: &Request) -> Option<Response> {
    if request.method != "POST" || !request.path().starts_with("/api/try/") {
        return None;
    }
    // The bot the editor is open for, refused here when it is not one (flow-switching plan, FS-1).
    let flow_root = match super::flow_root(admin, request) {
        Ok(root) => root,
        Err(refused) => return Some(refused),
    };
    let bot = request.query("bot");
    let result = match request.path() {
        "/api/try/turn" => turn(admin, bot.as_deref(), &flow_root, &request.body).await,
        "/api/try/state" => {
            state(
                admin,
                bot.as_deref().map(|c| (c, flow_root.as_path())),
                &request.body,
            )
            .await
        }
        "/api/try/reset" => reset(admin, &request.body).await,
        "/api/try/shop" => shop(admin, &request.body).await,
        // C1b (S8): the flow writes run on the blocking pool, under the save lock taken there.
        "/api/try/seed" => {
            let (admin, root) = (Arc::clone(admin), flow_root.clone());
            tokio::task::spawn_blocking(move || {
                let _saving = admin.save_lock();
                seed(&root)
            })
            .await
            .unwrap_or_else(|e| Err(TryError::Store(format!("the request did not finish: {e}"))))
        }
        "/api/try/setup" => Ok(setup(admin, bot.as_deref())),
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

/// A test chat's session for one bot (S5f, owner's answer 9): `{bot}/try/{chat}`, as every
/// session id starts with its bot; the shared library's editor is the one bot `local`. So one
/// made-up customer talking to two bots is two sessions, each with its own log and flow state.
fn session_of(bot: Option<&str>, chat: &str) -> SessionId {
    SessionId(format!("{}/try/{chat}", bot.unwrap_or(crate::DEFAULT_BOT)))
}

/// The fact scope of a chat: serve's own rule, the session id without its bot (`try/{chat}`). So
/// every bot of one chat reads what the customer told any of them, as serve's bots do.
fn scope_of(session: &SessionId) -> String {
    crate::bots::fact_scope(session).to_string()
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
        Guard::RoleIs { role, any_of } => format!("when {role} is {}", any_of.join(" or ")),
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

fn engine_for(
    chat: &Chat,
    set: &FlowSet,
    model: Model,
    classifier: Option<Arc<dyn TurnClassifier>>,
    labels: Labels,
) -> Result<Engine, TryError> {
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
        // The bot's set (or the open flow alone), switched by the classifier (FS-5, FS-6). Only
        // here, in the test chat, until hosted Jev is cleared for customer text (plan, D4).
        flows: Some(Arc::new(set.clone())),
        flow_classifier: classifier,
        // On for the test chat itself, whatever the bot's switch (C-D10).
        chat_elements: true,
        labels,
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
    // What the customer said this turn: for an answered element, the readable form the engine
    // composed (the option's label, or the form's "Label: value" pairs).
    let said = events
        .iter()
        .filter(|e| e.turn == turn)
        .find_map(|e| match &e.kind {
            EventKind::UserSaid { text } => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or("");
    for event in events.iter().filter(|e| e.turn == turn) {
        let (kind, text) = match &event.kind {
            EventKind::Offered { offers } => (
                "offered",
                offers
                    .iter()
                    .map(|o| offer_text(&o.element, &o.purpose))
                    .collect::<Vec<_>>()
                    .join(" · "),
            ),
            EventKind::Answered { answer, typed } => {
                let given = match &answer.given {
                    Given::Choice(id) => id.clone(),
                    Given::Form(values) => values.keys().cloned().collect::<Vec<_>>().join(", "),
                };
                let typed = typed
                    .as_deref()
                    .map(|t| format!(" (typed {t:?})"))
                    .unwrap_or_default();
                ("answered", format!("{} {given}{typed}", answer.element.0))
            }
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
                // A tool that did not act is not a broken one (flow handoffs plan, H-D1).
                ToolOutcome::Err { kind, detail } if kind == nscore::REFUSED => {
                    ("refused", detail.clone())
                }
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
            // FS-6: which flow the turn runs, why, and the classifier's answer, in hundredths.
            EventKind::FlowDecided {
                on,
                why,
                probabilities,
            } => {
                let answer = probabilities
                    .iter()
                    .map(|(k, p)| format!("{k} {:.2}", f64::from(p.get()) / 1000.0))
                    .collect::<Vec<_>>()
                    .join(", ");
                let why = serde_json::to_value(why)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_string))
                    .unwrap_or_default()
                    .replace('_', " ");
                // The editor names what was answered (chat-elements plan, `FlowWhy::Answered`).
                let why = if why == "answered" && !said.is_empty() {
                    format!("answered: {said}")
                } else {
                    why
                };
                let on = on.as_deref().unwrap_or("no flow (general)");
                let text = if answer.is_empty() {
                    format!("{on}: {why}")
                } else {
                    format!("{on}: {why} · {answer}")
                };
                ("flow", text)
            }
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

/// An offer as the step list shows it: the element, what it is for, its shape and its option or
/// field ids, as `normalize` prints it, labels left out.
fn offer_text(element: &Element, purpose: &Purpose) -> String {
    let purpose = match purpose {
        Purpose::Confirm { .. } => "confirm".to_string(),
        Purpose::Resume { flow } => format!("resume {flow}"),
        Purpose::Details { flow } => format!("details {flow}"),
    };
    let (kind, ids) = match &element.shape {
        Shape::Choices { options } => (
            "choices",
            options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
        ),
        Shape::Form { fields } => ("form", fields.iter().map(|f| f.role.as_str()).collect()),
    };
    format!("{} {purpose}: {kind} {}", element.id.0, ids.join(", "))
}

/// A reply's elements as the page draws them: the web chat's wire shape (`ns-channel-http`'s
/// `wire.rs`), `{"id", "kind", "options" | "fields": [{"name", "label", "input", "options"?}]}`.
/// What an element is *for* is left out, as on the wire.
// shortcut: a third copy of the wire shape (channel-http and channel-tcp keep one each, both
// crate-private); share one when a public wire type is approved.
fn elements_json(elements: &[Element]) -> serde_json::Value {
    let options = |options: &[nscore::chat::Choice]| {
        options
            .iter()
            .map(|o| serde_json::json!({ "id": o.id, "label": o.label }))
            .collect::<Vec<_>>()
    };
    serde_json::Value::Array(
        elements
            .iter()
            .map(|element| match &element.shape {
                Shape::Choices { options: list } => serde_json::json!({
                    "id": element.id.0,
                    "kind": "choices",
                    "options": options(list),
                }),
                Shape::Form { fields } => serde_json::json!({
                    "id": element.id.0,
                    "kind": "form",
                    "fields": fields
                        .iter()
                        .map(|f| {
                            let (input, list) = match &f.input {
                                Input::Text => ("text", None),
                                Input::Email => ("email", None),
                                Input::Date => ("date", None),
                                Input::Number => ("number", None),
                                Input::Choice { options: list } => ("choice", Some(options(list))),
                            };
                            let mut field = serde_json::json!({
                                "name": f.role,
                                "label": f.label,
                                "input": input,
                            });
                            if let Some(list) = list {
                                field["options"] = serde_json::json!(list);
                            }
                            field
                        })
                        .collect::<Vec<_>>(),
                }),
            })
            .collect(),
    )
}

/// An answer as the page sends it, with the web chat's rules: `{"element", "choice"}` for a press,
/// `{"element", "values"}` for a form, nothing else.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TryAnswer {
    element: String,
    #[serde(default)]
    choice: Option<String>,
    #[serde(default)]
    values: Option<BTreeMap<String, String>>,
}

/// The request's `answer`, if it has one; a malformed one is refused, as `POST /v1/messages` does.
fn answer_of(body: &serde_json::Value) -> Result<Option<Answer>, TryError> {
    let Some(raw) = body.get("answer").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let bad = || {
        TryError::BadRequest(
            "`answer` must be {\"element\", \"choice\"} or {\"element\", \"values\"}".into(),
        )
    };
    let wire: TryAnswer = serde_json::from_value(raw.clone()).map_err(|_| bad())?;
    let given = match (wire.choice, wire.values) {
        (Some(choice), None) => Given::Choice(choice),
        (None, Some(values)) => Given::Form(values),
        _ => return Err(bad()),
    };
    Ok(Some(Answer {
        element: ElementId(wire.element),
        given,
    }))
}

async fn turn(
    admin: &super::Admin,
    bot: Option<&str>,
    flow_root: &Path,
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
    let answer = answer_of(&body)?;
    let config = model_config(&admin.root, bot)?;
    let rest = bot.and_then(|_| config.library.rest_flow.clone());
    let labels = config.chat.labels.clone();
    let set = flows_for(bot.map(|c| (c, flow_root)), &flow, rest)?;
    let classifier = admin.chats.engines.classifier();
    // The model is made before the chat is opened, so a missing key opens (and evicts) no chat.
    let built = admin
        .chats
        .engines
        .build(TryChat {
            chats: &admin.chats,
            id: id.clone(),
            config,
            flows: &set,
            classifier,
            labels,
        })
        .await?;
    let TryEngine {
        engine,
        describe,
        chat,
    } = built;
    // tokio Mutex held across the turn's awaits on purpose: it serializes this one chat's turns.
    let _serial = chat.turn.lock().await;
    let session = session_of(bot, &id);
    let scope = scope_of(&session);
    let on_before = flow_on(chat.store.as_ref(), &session).await?;
    let before = run_state(chat.store.as_ref(), &scope, &set, on_before.as_deref()).await?;
    let reply = engine
        .run_turn_full(Incoming {
            answer,
            ..Incoming::text(session.clone(), text)
        })
        .await
        .map_err(|e| TryError::Engine(e.to_string()))?;
    let events = chat
        .store
        .load(&session)
        .await
        .map_err(|e| TryError::Store(e.to_string()))?;
    let turn = events.iter().map(|e| e.turn).max().unwrap_or(0);
    let on_after = nsengine::state::fold(&events).active_flow;
    let after = run_state(chat.store.as_ref(), &scope, &set, on_after.as_deref()).await?;
    // This turn's flow decisions: the one at its start (FS-5), when the set had something to decide,
    // then any handoff an edge made after a tool returned (flow handoffs plan). `flow` stays the first.
    // `resumed`: the decision put on the flow that was paused just before it (flow-closing plan),
    // whatever its reason, since a return that leaves another waiting flow is `interrupted`.
    let decisions: Vec<serde_json::Value> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| e.turn == turn)
        .filter_map(|(at, e)| match &e.kind {
            EventKind::FlowDecided {
                on,
                why,
                probabilities,
            } => {
                let before = nsengine::state::fold(&events[..at]);
                let resumed = before
                    .live_pause(&set, turn)
                    .is_some_and(|p| on.as_deref() == Some(p.flow.as_str()));
                Some(serde_json::json!({
                    "on": on,
                    "why": why,
                    "probabilities": probabilities,
                    "resumed": resumed,
                }))
            }
            _ => None,
        })
        .collect();
    // The pause the next turn starts with, and how many turns it has left, counting that one.
    let next = turn + 1;
    let paused = nsengine::state::fold(&events)
        .live_pause(&set, next)
        .filter(|_| set.len() > 1)
        .map(|p| {
            serde_json::json!({
                "flow": p.flow,
                "since": p.since,
                "last_turn": p.since + PAUSE_TURNS - 1,
                "turns_left": p.since + PAUSE_TURNS - next,
            })
        });
    Ok(serde_json::json!({
        "reply": reply.text,
        "elements": elements_json(&reply.elements),
        "turn": turn,
        "model": describe,
        "flows": set.ids().collect::<Vec<_>>(),
        "rest": set.rest().map(|f| f.id.clone()),
        "flow": decisions.first(),
        "decisions": decisions,
        "before": before,
        "after": after,
        "paused": paused,
        "steps": steps(&events, turn),
    }))
}

/// The flows a chat runs. In a bot's editor, every flow the bot has, with the one open in
/// the editor (saved or not) in place of its saved version; flows switched off are left out, as at
/// startup; and the bot's rest flow, `rest`. In the shared library's editor, the open flow alone,
/// on even when it is switched off, since trying it is the point.
fn flows_for(
    bot: Option<(&str, &Path)>,
    open: &FlowDef,
    rest: Option<String>,
) -> Result<FlowSet, TryError> {
    let Some((_, root)) = bot else {
        let mut alone = open.clone();
        alone.disabled = false;
        return FlowSet::new(vec![alone]).map_err(|e| TryError::InvalidFlow(vec![e.to_string()]));
    };
    let mut flows = vec![open.clone()];
    for summary in crate::flowlib::list(root).map_err(TryError::Store)? {
        if summary.id == open.id {
            continue;
        }
        if let Some(flow) =
            crate::flowlib::load(root, &summary.id, None).map_err(TryError::Store)?
        {
            flows.push(flow);
        }
    }
    FlowSet::new(flows)
        .map(|set| set.with_rest(rest))
        .map_err(|e| TryError::InvalidFlow(vec![e.to_string()]))
}

/// The flow that is on as the engine sees it: the one named, while the set holds it, else, in a set
/// that switches (two or more flows), its rest flow (flow handoffs plan, the rest node), else the
/// set's only flow.
fn on_flow<'a>(set: &'a FlowSet, on: Option<&str>) -> Option<&'a FlowDef> {
    on.and_then(|id| set.get(id))
        .or_else(|| set.rest().filter(|_| set.len() > 1))
        .or_else(|| set.sole())
}

/// Which flow the chat's last decision left on.
async fn flow_on(store: &dyn MemoryStore, session: &SessionId) -> Result<Option<String>, TryError> {
    let events = store
        .load(session)
        .await
        .map_err(|e| TryError::Store(e.to_string()))?;
    Ok(nsengine::state::fold(&events).active_flow)
}

/// What the flow that is on makes of the chat's memory (`flow_state`, plus `on`), or, with none on,
/// the general bot's view: every fact as "other", the tools no flow names, and its guidance line.
/// Resting on a flow, both, as the engine offers them (`rest: true`).
async fn run_state(
    store: &dyn MemoryStore,
    scope: &str,
    set: &FlowSet,
    on: Option<&str>,
) -> Result<serde_json::Value, TryError> {
    if let Some(flow) = on_flow(set, on) {
        let mut state = flow_state(store, scope, flow).await?;
        state["on"] = serde_json::json!(flow.id);
        let resting = set.len() > 1 && set.rest().is_some_and(|r| r.id == flow.id);
        state["rest"] = serde_json::json!(resting);
        if resting {
            let tools: Vec<String> = SAMPLE_TOOL_NAMES.iter().map(|t| t.to_string()).collect();
            let mut offered = BTreeSet::new();
            if let Some(list) = state["offered"].as_array() {
                offered.extend(list.iter().filter_map(|t| t.as_str().map(str::to_string)));
            }
            offered.extend(set.general_offer(&tools).tools);
            state["offered"] = serde_json::json!(offered);
            let note = [
                state["note"].as_str().map(str::to_string),
                set.capabilities(),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
            state["note"] = serde_json::json!((!note.is_empty()).then(|| note.join("\n")));
        }
        return Ok(state);
    }
    let facts = store
        .facts(scope, "")
        .await
        .map_err(|e| TryError::Store(e.to_string()))?;
    let tools: Vec<String> = SAMPLE_TOOL_NAMES.iter().map(|t| t.to_string()).collect();
    let offer = set.general_offer(&tools);
    Ok(serde_json::json!({
        "on": null,
        "slots": [],
        "actions": [],
        "offered": offer.tools.iter().collect::<Vec<_>>(),
        "missing": [],
        "note": set.capabilities(),
        "other_facts": facts
            .iter()
            .map(|f| serde_json::json!({ "key": f.key, "value": f.value }))
            .collect::<Vec<_>>(),
    }))
}

/// The flow's view of the chat, and optionally one detail set or cleared by hand first (no model call).
async fn state(
    admin: &super::Admin,
    bot: Option<(&str, &Path)>,
    bytes: &[u8],
) -> Result<serde_json::Value, TryError> {
    let body = body(bytes)?;
    let id = chat_id(&body)?;
    let flow = flow_of(&body)?;
    let rest = rest_flow(&admin.root, bot.map(|(c, _)| c));
    let flows = flows_for(bot, &flow, rest)?;
    let chat = admin.chats.chat(&id).await;
    // tokio Mutex held across the store's awaits on purpose: a hand edit never lands mid-turn.
    let _serial = chat.turn.lock().await;
    let session = session_of(bot.map(|(b, _)| b), &id);
    let scope = scope_of(&session);
    if let Some(set) = body.get("set") {
        // A key some flow of the chat names: the panel shows the chips of whichever flow is on.
        let named = |k: &str| {
            flows
                .ids()
                .filter_map(|id| flows.get(id))
                .any(|f| f.roles.values().any(|s| s == k))
        };
        let key = set
            .get("key")
            .and_then(|v| v.as_str())
            .filter(|k| named(k))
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
    let on = flow_on(chat.store.as_ref(), &session).await?;
    run_state(chat.store.as_ref(), &scope, &flows, on.as_deref()).await
}

async fn reset(admin: &super::Admin, bytes: &[u8]) -> Result<serde_json::Value, TryError> {
    let id = chat_id(&body(bytes)?)?;
    let dropped = admin.chats.open.lock().await.remove(&id).is_some();
    Ok(serde_json::json!({ "reset": id, "had_history": dropped }))
}

async fn shop(admin: &super::Admin, bytes: &[u8]) -> Result<serde_json::Value, TryError> {
    let id = chat_id(&body(bytes)?)?;
    let mut snapshot = admin.chats.chat(&id).await.shop.snapshot();
    // The made-up shop's own name, under the word the page uses for it (S5r). "company" is the key
    // the library crate's sample shop writes (`components-std`), outside this app's wording.
    if let Some(map) = snapshot.as_object_mut() {
        if let Some(name) = map.remove("company") {
            map.insert("shop".to_string(), name);
        }
    }
    Ok(snapshot)
}

/// What the bot map draws around the flows (flow-editor plan, section 8): the tools a test chat
/// registers, the confidence a flow switch needs, in thousandths, whether a classifier is set, and
/// the bot's rest flow (flow handoffs plan; left out when it is the general bot).
fn setup(admin: &super::Admin, bot: Option<&str>) -> serde_json::Value {
    let mut out = serde_json::json!({
        "tools": SAMPLE_TOOL_NAMES,
        "min_confidence": EngineConfig::default().flow_min_confidence.get(),
        "classifier": admin.chats.engines.classifier().is_some(),
    });
    if let Some(rest) = rest_flow(&admin.root, bot) {
        out["rest"] = serde_json::json!(rest);
    }
    out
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
    use crate::config::Role;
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

    /// FS-1. The test chat runs on the bot's model: config.toml with the bot's own model.
    #[test]
    fn the_test_chat_model_is_the_bot_s() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[llm.emitter]\nmodel = \"base-model\"\n\
             [[bots]]\nid = \"acme\"\nmodel = \"acme-model\"\n",
        )
        .unwrap();
        let model_of = |bot: Option<&str>| {
            let cfg = model_config(dir.path(), bot).expect("a config");
            cfg.llm.role(Role::Emitter).expect("an emitter").model
        };
        assert_eq!(model_of(Some("acme")), "acme-model");
        assert_eq!(model_of(None), "base-model");
    }

    /// S1 (F4). The test chat's config for a bot on its own provider account and key is that
    /// account's: its provider's endpoint, its key variable and its model, not Shared's.
    #[test]
    fn the_test_chat_of_a_bot_with_its_own_account_uses_its_provider_and_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm.emitter]
model = \"base-model\"
             [[bots]]
id = \"sales\"
model = \"mistral-small\"
             [bots.llm]
provider = \"mistral\"
api_key_env = \"NS_BOT_SALES_LLM_KEY\"
",
        )
        .unwrap();
        let cfg = model_config(dir.path(), Some("sales")).expect("a config");
        let emitter = cfg.llm.role(Role::Emitter).expect("an emitter");
        assert_eq!(emitter.model, "mistral-small");
        assert_eq!(emitter.base_url.as_deref(), Some("https://api.mistral.ai"));
        assert_eq!(emitter.api_key_env, "NS_BOT_SALES_LLM_KEY");
    }

    /// S1 (F4). A bot's own `[memory]` reaches its test chat's config.
    #[test]
    fn the_test_chat_of_a_bot_takes_its_own_memory_window() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[memory]
window_turns = 9
             [[bots]]
id = \"sales\"
[bots.memory]
window_turns = 3
             [[bots]]
id = \"returns\"
",
        )
        .unwrap();
        let window = |bot| {
            model_config(dir.path(), Some(bot))
                .expect("a config")
                .memory
                .window_turns
        };
        assert_eq!(window("sales"), 3);
        assert_eq!(window("returns"), 9);
    }

    /// S1 (F4). A bot with no keys of its own is tried on Shared's provider and key, as before.
    #[test]
    fn the_test_chat_of_a_bot_without_its_own_keys_uses_shared_s() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]
provider = \"mistral\"
api_key_env = \"SHARED_KEY\"
             [llm.emitter]
model = \"base-model\"
             [[bots]]
id = \"sales\"
model = \"sales-model\"
",
        )
        .unwrap();
        let shared = model_config(dir.path(), None).expect("a config");
        let shared = shared.llm.role(Role::Emitter).expect("an emitter");
        let cfg = model_config(dir.path(), Some("sales")).expect("a config");
        let emitter = cfg.llm.role(Role::Emitter).expect("an emitter");
        assert_eq!(emitter.model, "sales-model");
        assert_eq!(emitter.base_url, shared.base_url);
        assert_eq!(emitter.api_key_env, "SHARED_KEY");
        assert_eq!(emitter.api_key_env, shared.api_key_env);
    }

    /// S5d. A bot's own `rest_flow` beats `[library] rest_flow`; a bot without one takes the
    /// library's; the shared library's editor has none.
    #[test]
    fn a_bot_s_rest_flow_beats_the_library_s() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "[library]\nrest_flow = \"triage\"\n\
             [[bots]]\nid = \"acme\"\nrest_flow = \"lookup\"\n[[bots]]\nid = \"beta\"\n",
        )
        .unwrap();
        assert_eq!(
            rest_flow(dir.path(), Some("acme")).as_deref(),
            Some("lookup")
        );
        assert_eq!(
            rest_flow(dir.path(), Some("beta")).as_deref(),
            Some("triage")
        );
        assert_eq!(rest_flow(dir.path(), None), None);
    }

    /// S5f: a test chat's session starts with its bot, as every session id does; the shared
    /// library's editor is the one bot `local`. Its facts are scoped as serve scopes them.
    #[test]
    fn a_test_chat_session_starts_with_its_bot() {
        assert_eq!(session_of(Some("sales"), "c1").0, "sales/try/c1");
        assert_eq!(session_of(None, "c1").0, "local/try/c1");
        assert_eq!(scope_of(&session_of(Some("sales"), "c1")), "try/c1");
        assert_eq!(
            scope_of(&session_of(Some("sales"), "c1")),
            scope_of(&session_of(Some("returns"), "c1")),
            "one chat, one customer, whichever bot"
        );
    }

    /// S5f: two bots, `sales` and `returns`, with no flows of their own.
    fn sales_and_returns(root: &Path) {
        std::fs::write(
            root.join("config.toml"),
            "[[bots]]\nid = \"sales\"\n[[bots]]\nid = \"returns\"\n",
        )
        .unwrap();
    }

    /// The value of `role` in a state's slots.
    fn slot(state: &serde_json::Value, role: &str) -> serde_json::Value {
        state["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == role)
            .unwrap()["value"]
            .clone()
    }

    /// The flow's view of `chat` for `bot`, with nothing set.
    async fn view(admin: &Arc<super::super::Admin>, bot: &str, chat: &str) -> serde_json::Value {
        let response = post(
            admin,
            &format!("/api/try/state?bot={bot}"),
            serde_json::json!({ "chat": chat, "flow": order_flow() }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        json_of(&response)
    }

    /// S5f (owner's answer 9): what the customer told one bot, the other bot of the same chat
    /// reads, as serve's bots do.
    #[tokio::test]
    async fn one_chat_s_bots_share_what_the_customer_told_one() {
        let dir = tempfile::tempdir().unwrap();
        sales_and_returns(dir.path());
        let admin = admin(
            dir.path(),
            scripted(vec![remember(
                "customer.email",
                "jana.novakova@example.com",
            )]),
        );
        let told = post(
            &admin,
            "/api/try/turn?bot=sales",
            serde_json::json!({ "chat": "c1", "flow": order_flow(), "text": "I'm jana.novakova@example.com" }),
        )
        .await;
        assert_eq!(told.status, 200, "{}", String::from_utf8_lossy(&told.body));
        let returns = view(&admin, "returns", "c1").await;
        assert_eq!(slot(&returns, "email"), "jana.novakova@example.com");
    }

    /// S5f: one chat, two bots, two logs: a turn with `sales` writes `sales/try/c1` and nothing
    /// under `returns/try/c1`.
    #[tokio::test]
    async fn each_bot_keeps_its_own_log_in_one_chat() {
        let dir = tempfile::tempdir().unwrap();
        sales_and_returns(dir.path());
        let admin = admin(
            dir.path(),
            scripted(vec![remember(
                "customer.email",
                "jana.novakova@example.com",
            )]),
        );
        let told = post(
            &admin,
            "/api/try/turn?bot=sales",
            serde_json::json!({ "chat": "c1", "flow": order_flow(), "text": "hello" }),
        )
        .await;
        assert_eq!(told.status, 200, "{}", String::from_utf8_lossy(&told.body));
        let chat = admin.chats.chat("c1").await;
        let sales = chat
            .store
            .load(&session_of(Some("sales"), "c1"))
            .await
            .unwrap();
        let returns = chat
            .store
            .load(&session_of(Some("returns"), "c1"))
            .await
            .unwrap();
        assert!(!sales.is_empty(), "the turn is in sales's log");
        assert!(returns.is_empty(), "and in nobody else's");
    }

    /// S5f: another chat id is another customer: it reads nothing of the first.
    #[tokio::test]
    async fn another_chat_reads_nothing_of_it() {
        let dir = tempfile::tempdir().unwrap();
        sales_and_returns(dir.path());
        let admin = admin(dir.path(), scripted(vec![]));
        set_by_hand_for(
            &admin,
            "sales",
            "c1",
            "customer.email",
            "jana.novakova@example.com",
        )
        .await;
        assert_eq!(
            slot(&view(&admin, "returns", "c1").await, "email"),
            "jana.novakova@example.com"
        );
        assert_eq!(
            slot(&view(&admin, "returns", "c2").await, "email"),
            serde_json::Value::Null
        );
        assert_eq!(
            slot(&view(&admin, "sales", "c2").await, "email"),
            serde_json::Value::Null
        );
    }

    async fn set_by_hand_for(
        admin: &Arc<super::super::Admin>,
        bot: &str,
        chat: &str,
        key: &str,
        value: &str,
    ) {
        let response = post(
            admin,
            &format!("/api/try/state?bot={bot}"),
            serde_json::json!({ "chat": chat, "flow": order_flow(), "set": { "key": key, "value": value } }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
    }

    fn admin(root: &Path, model: ModelFactory) -> Arc<super::super::Admin> {
        Arc::new(super::super::Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: crate::process_is_set(),
            hooks: Arc::new(crate::Standalone),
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

    /// The order flow with a form for both its details (chat-elements plan, CE-4).
    fn order_flow_with_inputs() -> serde_json::Value {
        let mut flow = order_flow();
        flow["inputs"] = serde_json::json!({
            "email": { "label": "Email", "input": { "type": "email" } },
            "order_number": { "label": "Order number", "input": { "type": "text" } },
        });
        flow
    }

    /// CE-4. A waiting flow with inputs comes back with its form in the wire shape, whatever the
    /// bot's switch; the form's answer fills both details with no model extraction, and the
    /// step list names the offer and the answer.
    #[tokio::test]
    async fn the_test_chat_returns_a_form_and_takes_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        let flow = order_flow_with_inputs();
        let first = post(
            &admin,
            "/api/try/turn",
            serde_json::json!({ "chat": "f", "flow": flow, "text": "Where is my order?" }),
        )
        .await;
        assert_eq!(
            first.status,
            200,
            "{}",
            String::from_utf8_lossy(&first.body)
        );
        let out = json_of(&first);
        assert!(out["reply"].is_string(), "{out}");
        let elements = out["elements"].as_array().unwrap();
        assert_eq!(elements.len(), 1, "{out}");
        let form = &elements[0];
        assert_eq!(form["kind"], "form");
        let names: Vec<&str> = form["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["email", "order_number"]);
        assert_eq!(form["fields"][0]["input"], "email");
        assert_eq!(form["fields"][0]["label"], "Email");
        assert!(form.get("purpose").is_none(), "{form}");
        let steps = out["steps"].as_array().unwrap();
        assert!(
            steps.iter().any(|s| s["kind"] == "offered"
                && s["text"]
                    .as_str()
                    .unwrap()
                    .contains("details order_status: form email, order_number")),
            "{steps:?}"
        );

        let element = form["id"].as_str().unwrap();
        let second = post(
            &admin,
            "/api/try/turn",
            serde_json::json!({
                "chat": "f",
                "flow": flow,
                "text": "Email: jana.novakova@example.com, Order number: ZR-1001",
                "answer": {
                    "element": element,
                    "values": { "email": "jana.novakova@example.com", "order_number": "ZR-1001" },
                },
            }),
        )
        .await;
        assert_eq!(
            second.status,
            200,
            "{}",
            String::from_utf8_lossy(&second.body)
        );
        let out = json_of(&second);
        assert_eq!(out["after"]["missing"], serde_json::json!([]), "{out}");
        assert_eq!(out["elements"], serde_json::json!([]));
        let value = |role: &str| {
            out["after"]["slots"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["role"] == role)
                .unwrap()["value"]
                .clone()
        };
        assert_eq!(value("email"), "jana.novakova@example.com");
        assert_eq!(value("order_number"), "ZR-1001");
        let steps = out["steps"].as_array().unwrap();
        assert!(
            steps.iter().any(|s| s["kind"] == "answered"
                && s["text"] == format!("{element} email, order_number")),
            "{steps:?}"
        );
    }

    /// CE-4. An answer of any other shape is a 400, as on `POST /v1/messages`; nothing runs.
    #[tokio::test]
    async fn a_malformed_answer_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin(dir.path(), scripted(vec![]));
        for answer in [
            serde_json::json!({ "element": "1-1" }),
            serde_json::json!({ "element": "1-1", "choice": "a", "values": {} }),
            serde_json::json!({ "element": "1-1", "choice": "a", "purpose": "confirm" }),
            serde_json::json!("1-1"),
        ] {
            let response = post(
                &admin,
                "/api/try/turn",
                serde_json::json!({ "chat": "m", "flow": order_flow_with_inputs(), "text": "x", "answer": answer }),
            )
            .await;
            assert_eq!(response.status, 400, "{answer}");
        }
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
            serde_json::json!(["order_status", "returns", "arrange_pickup", "triage"])
        );
        let second = json_of(&post(&admin, "/api/try/seed", serde_json::json!({})).await);
        assert_eq!(second["written"], serde_json::json!([]));
        assert_eq!(
            second["kept"],
            serde_json::json!(["order_status", "returns", "arrange_pickup", "triage"])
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
    // ---- FS-6: a bot's chat runs its whole flow set ----

    /// A classifier that gives the same answer every time, in thousandths per option.
    struct Says(std::collections::BTreeMap<String, nscore::Permille>);

    #[async_trait::async_trait]
    impl nscore::TurnClassifier for Says {
        async fn classify(
            &self,
            _req: &nscore::ClassifyRequest<'_>,
        ) -> Result<nscore::Classification, nscore::ClassifyError> {
            nscore::Classification::new(self.0.clone())
                .ok_or_else(|| nscore::ClassifyError::Malformed("test answer".into()))
        }
    }

    fn always(general: u16, order_status: u16, returns: u16) -> ClassifierFactory {
        let p = |v: u16| nscore::Permille::new(v).unwrap();
        let says: Arc<dyn nscore::TurnClassifier> =
            Arc::new(Says(std::collections::BTreeMap::from([
                ("general".to_string(), p(general)),
                ("order_status".to_string(), p(order_status)),
                ("returns".to_string(), p(returns)),
            ])));
        Arc::new(move || Some(says.clone()))
    }

    /// A bot `acme` whose folder holds every sample flow.
    fn acme_with_samples(root: &Path) {
        std::fs::write(root.join("config.toml"), "[[bots]]\nid = \"acme\"\n").unwrap();
        let own = crate::bots::bot_flow_root(root, "acme");
        for (_, text) in SAMPLE_FLOWS {
            crate::flowlib::put(&own, &serde_json::from_str(text).unwrap()).unwrap();
        }
    }

    fn admin_with(root: &Path, classifier: ClassifierFactory) -> Arc<super::super::Admin> {
        Arc::new(super::super::Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: crate::process_is_set(),
            hooks: Arc::new(crate::Standalone),
            chats: Chats::with_model(scripted(vec![])).with_classifier(classifier),
        })
    }

    /// The bot map's frame: the chat's tools, the engine's switch threshold, and whether a
    /// classifier is set; refused, as every test-chat endpoint is, for a bot that is not one.
    #[tokio::test]
    async fn setup_names_the_chat_tools_the_threshold_and_the_classifier() {
        let dir = tempfile::tempdir().unwrap();
        acme_with_samples(dir.path());
        let with = admin_with(dir.path(), always(0, 0, 1000));
        let out = json_of(&post(&with, "/api/try/setup?bot=acme", serde_json::json!({})).await);
        assert_eq!(
            out,
            serde_json::json!({
                "tools": ["find_customer", "order_status", "request_return", "book_pickup", "cancel_pickup"],
                "min_confidence": 700,
                "classifier": true,
            })
        );
        let without = admin_with(dir.path(), Arc::new(|| None));
        let out = json_of(&post(&without, "/api/try/setup?bot=acme", serde_json::json!({})).await);
        assert_eq!(out["classifier"], false);
        let missing = post(&without, "/api/try/setup?bot=nope", serde_json::json!({})).await;
        assert_eq!(missing.status, 404);
    }

    /// A classifier that gives its queued answers in turn, one per call.
    struct Queued(std::sync::Mutex<std::collections::VecDeque<nscore::Classification>>);

    #[async_trait::async_trait]
    impl nscore::TurnClassifier for Queued {
        async fn classify(
            &self,
            _req: &nscore::ClassifyRequest<'_>,
        ) -> Result<nscore::Classification, nscore::ClassifyError> {
            self.0
                .lock()
                .unwrap()
                .pop_front()
                .ok_or_else(|| nscore::ClassifyError::Unavailable("nothing queued".into()))
        }
    }

    /// Flow-closing plan, FC-4: a side question pauses the waiting flow, the turn says so and for how
    /// long, and naming the flow again is marked as resumed.
    #[tokio::test]
    async fn a_paused_flow_is_shown_and_its_return_is_marked_resumed() {
        let dir = tempfile::tempdir().unwrap();
        acme_with_samples(dir.path());
        let p = |v: u16| nscore::Permille::new(v).unwrap();
        let answer = |id: &str| {
            nscore::Classification::new(std::collections::BTreeMap::from([(
                id.to_string(),
                p(1000),
            )]))
            .unwrap()
        };
        let queued: Arc<dyn nscore::TurnClassifier> = Arc::new(Queued(std::sync::Mutex::new(
            [answer("returns"), answer("general"), answer("returns")].into(),
        )));
        let admin = admin_with(dir.path(), Arc::new(move || Some(queued.clone())));
        let mut outs = Vec::new();
        for text in [
            "Chci vrátit kávu.",
            "Máte bezkofeinovou?",
            "ano, pokračujme",
        ] {
            let response = post(
                &admin,
                "/api/try/turn?bot=acme",
                serde_json::json!({ "chat": "pause", "flow": order_flow(), "text": text }),
            )
            .await;
            assert_eq!(
                response.status,
                200,
                "{}",
                String::from_utf8_lossy(&response.body)
            );
            outs.push(json_of(&response));
        }
        assert_eq!(outs[0]["paused"], serde_json::Value::Null);
        assert_eq!(outs[1]["flow"]["why"], "interrupted");
        assert_eq!(outs[1]["flow"]["resumed"], false);
        assert_eq!(
            outs[1]["paused"],
            serde_json::json!({"flow": "returns", "since": 2, "last_turn": 4, "turns_left": 2})
        );
        assert_eq!(outs[2]["flow"]["on"], "returns");
        assert_eq!(outs[2]["flow"]["why"], "switched");
        assert_eq!(outs[2]["flow"]["resumed"], true);
        assert_eq!(outs[2]["paused"], serde_json::Value::Null);
    }

    #[test]
    fn the_sample_flows_say_what_they_handle() {
        for (id, text) in SAMPLE_FLOWS {
            let flow: FlowDef = serde_json::from_str(text).unwrap();
            assert!(!flow.description.trim().is_empty(), "{id}");
        }
    }

    #[tokio::test]
    async fn a_bot_chat_runs_its_whole_set_and_shows_the_switch() {
        let dir = tempfile::tempdir().unwrap();
        acme_with_samples(dir.path());
        let admin = admin_with(dir.path(), always(0, 0, 1000));
        // The editor has order_status open; the classifier sends the customer to returns.
        let response = post(
            &admin,
            "/api/try/turn?bot=acme",
            serde_json::json!({ "chat": "set", "flow": order_flow(), "text": "Chci vrátit kávu." }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        let out = json_of(&response);
        assert_eq!(
            out["flows"],
            serde_json::json!(["arrange_pickup", "order_status", "returns", "triage"])
        );
        assert_eq!(out["flow"]["on"], "returns");
        assert_eq!(out["flow"]["why"], "switched");
        assert_eq!(out["flow"]["probabilities"]["returns"], 1000);
        assert_eq!(
            out["before"]["on"],
            serde_json::Value::Null,
            "general before the first turn"
        );
        assert_eq!(out["after"]["on"], "returns");
        let roles: Vec<&str> = out["after"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["role"].as_str().unwrap())
            .collect();
        assert!(
            roles.contains(&"reason"),
            "the state shown is the returns flow's: {roles:?}"
        );
    }

    #[tokio::test]
    async fn without_a_classifier_a_bot_chat_stays_general() {
        let dir = tempfile::tempdir().unwrap();
        acme_with_samples(dir.path());
        let admin = admin_with(dir.path(), Arc::new(|| None));
        let response = post(
            &admin,
            "/api/try/turn?bot=acme",
            serde_json::json!({ "chat": "gen", "flow": order_flow(), "text": "Dobrý den" }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        let out = json_of(&response);
        assert_eq!(out["flow"]["why"], "no_classifier");
        assert_eq!(out["after"]["on"], serde_json::Value::Null);
        assert!(
            out["after"]["note"]
                .as_str()
                .unwrap()
                .contains("Besides general questions"),
            "{}",
            out["after"]
        );
        let offered = out["after"]["offered"].as_array().unwrap();
        assert!(
            offered.is_empty(),
            "every sample tool belongs to a flow: {offered:?}"
        );
    }

    #[tokio::test]
    async fn the_shared_library_chat_runs_the_open_flow_alone() {
        let dir = tempfile::tempdir().unwrap();
        let admin = admin_with(dir.path(), always(0, 0, 1000));
        let response = post(
            &admin,
            "/api/try/turn",
            serde_json::json!({ "chat": "one", "flow": order_flow(), "text": "Kde je ZR-1002?" }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        let out = json_of(&response);
        assert_eq!(
            out["flow"],
            serde_json::Value::Null,
            "one flow: nothing to decide"
        );
        assert_eq!(out["after"]["on"], "order_status");
    }

    // ---- flow handoffs (FH-3): edges and the rest node in the bot test chat ----

    /// A model that plays one list of proposals per turn, in order, then nothing.
    fn scripted_turns(turns: Vec<Vec<Proposal>>) -> ModelFactory {
        let turns = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from(
            turns,
        )));
        Arc::new(move |_cfg: AppConfig| {
            let next = turns.lock().unwrap().pop_front().unwrap_or_default();
            Ok(Model {
                emitter: Box::new(ScriptedEmitter::new(next)),
                schema_profile: SchemaProfile::default(),
                describe: "scripted".into(),
            })
        })
    }

    fn call(tool: &str, args: serde_json::Value) -> Proposal {
        Proposal {
            rationale: "the flow's next step".into(),
            action: tool.into(),
            args,
        }
    }

    /// A flow naming `roles` with one action on `tool`, open once `gate` is filled, and its edges.
    fn edge_flow(
        id: &str,
        roles: serde_json::Value,
        tool: &str,
        gate: &[&str],
        then: serde_json::Value,
    ) -> serde_json::Value {
        serde_json::json!({
            "id": id,
            "version": 1,
            "description": format!("{id}, for the handoff tests"),
            "roles": roles,
            "required_roles": [],
            "actions": [{
                "name": format!("{id}_step"),
                "component": tool,
                "reads": [],
                "writes": [],
                "write_scope": "conversation",
                "args": {},
                "when": { "when": "roles_filled", "value": gate },
                "then": then,
            }],
            "fast_path": [],
            "reply_template": null,
            "templates": {},
            "follow_up_ms": null,
        })
    }

    /// Bot `acme` resting on `lookup`: `lookup` finds the customer, then hands off to `orders`;
    /// `orders` checks an order, then goes back to `lookup`, forgetting the email. Returns `lookup`.
    fn acme_with_a_loop(root: &Path) -> serde_json::Value {
        std::fs::write(
            root.join("config.toml"),
            "[[bots]]\nid = \"acme\"\nrest_flow = \"lookup\"\n",
        )
        .unwrap();
        let own = crate::bots::bot_flow_root(root, "acme");
        let lookup = edge_flow(
            "lookup",
            serde_json::json!({ "email": "customer.email" }),
            "find_customer",
            &["email"],
            serde_json::json!([{ "to": "orders" }]),
        );
        let orders = edge_flow(
            "orders",
            serde_json::json!({ "email": "customer.email", "order_number": "order.number" }),
            "order_status",
            &["email", "order_number"],
            serde_json::json!([{ "to": "lookup", "forget": ["email"] }]),
        );
        for f in [&lookup, &orders] {
            crate::flowlib::put(&own, &serde_json::from_value(f.clone()).unwrap()).unwrap();
        }
        lookup
    }

    async fn set_by_hand(
        admin: &Arc<super::super::Admin>,
        chat: &str,
        flow: &serde_json::Value,
        key: &str,
        value: &str,
    ) {
        let response = post(
            admin,
            "/api/try/state?bot=acme",
            serde_json::json!({ "chat": chat, "flow": flow, "set": { "key": key, "value": value } }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
    }

    async fn turn_ok(
        admin: &Arc<super::super::Admin>,
        chat: &str,
        flow: &serde_json::Value,
    ) -> serde_json::Value {
        let response = post(
            admin,
            "/api/try/turn?bot=acme",
            serde_json::json!({ "chat": chat, "flow": flow, "text": "dobrý den" }),
        )
        .await;
        assert_eq!(
            response.status,
            200,
            "{}",
            String::from_utf8_lossy(&response.body)
        );
        json_of(&response)
    }

    /// The bot's rest flow is on from the first turn, with no classifier; setup names it.
    #[tokio::test]
    async fn the_bot_s_rest_flow_is_on_at_the_first_turn() {
        let dir = tempfile::tempdir().unwrap();
        let lookup = acme_with_a_loop(dir.path());
        let admin = Arc::new(super::super::Admin {
            root: dir.path().to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: crate::process_is_set(),
            hooks: Arc::new(crate::Standalone),
            chats: Chats::with_model(scripted_turns(vec![])),
        });
        let setup = json_of(&post(&admin, "/api/try/setup?bot=acme", serde_json::json!({})).await);
        assert_eq!(setup["rest"], "lookup");
        let out = turn_ok(&admin, "rest", &lookup).await;
        assert_eq!(out["rest"], "lookup");
        assert_eq!(out["flow"]["on"], "lookup");
        assert_eq!(out["flow"]["why"], "no_classifier");
        assert_eq!(out["after"]["on"], "lookup");
        assert_eq!(out["after"]["rest"], true);
        assert!(
            out["after"]["note"]
                .as_str()
                .unwrap()
                .contains("Besides general questions"),
            "resting, the note carries the capabilities line: {}",
            out["after"]
        );
    }

    /// A tool's edge hands the chat to the next flow in the same turn; the turn's `decisions` list
    /// it after the first. The edge back forgets the detail it names.
    #[tokio::test]
    async fn an_edge_hands_off_and_a_back_edge_clears_a_detail() {
        let dir = tempfile::tempdir().unwrap();
        let lookup = acme_with_a_loop(dir.path());
        let email = "jana.novakova@example.com";
        let admin = Arc::new(super::super::Admin {
            root: dir.path().to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: crate::process_is_set(),
            hooks: Arc::new(crate::Standalone),
            chats: Chats::with_model(scripted_turns(vec![
                vec![call("find_customer", serde_json::json!({ "email": email }))],
                vec![call(
                    "order_status",
                    serde_json::json!({ "order_number": "ZR-1002", "email": email }),
                )],
            ])),
        });
        set_by_hand(&admin, "loop", &lookup, "customer.email", email).await;
        let out = turn_ok(&admin, "loop", &lookup).await;
        let whys: Vec<(&str, &str)> = out["decisions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|d| (d["on"].as_str().unwrap(), d["why"].as_str().unwrap()))
            .collect();
        assert_eq!(
            whys,
            vec![("lookup", "no_classifier"), ("orders", "handed_off")],
            "{}",
            out["steps"]
        );
        assert_eq!(
            out["flow"]["on"], "lookup",
            "`flow` stays the first decision"
        );
        assert_eq!(out["after"]["on"], "orders");

        set_by_hand(&admin, "loop", &lookup, "order.number", "ZR-1002").await;
        let out = turn_ok(&admin, "loop", &lookup).await;
        let last = out["decisions"].as_array().unwrap().last().unwrap().clone();
        assert_eq!(last["on"], "lookup");
        assert_eq!(last["why"], "handed_off");
        assert_eq!(out["after"]["on"], "lookup");
        let email_slot = out["after"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["role"] == "email")
            .unwrap()
            .clone();
        assert_eq!(
            email_slot["value"],
            serde_json::Value::Null,
            "the back edge forgot the email: {}",
            out["after"]
        );
    }

    fn sample(id: &str) -> serde_json::Value {
        let (_, text) = SAMPLE_FLOWS.iter().find(|(i, _)| *i == id).unwrap();
        serde_json::from_str(text).unwrap()
    }

    /// FH-4: the samples form a graph with no dangling edge, both with `triage` at rest and with none.
    #[test]
    fn the_sample_graph_draws_no_warnings() {
        let flows: Vec<FlowDef> = SAMPLE_FLOWS
            .iter()
            .map(|(_, text)| serde_json::from_str(text).unwrap())
            .collect();
        for rest in [Some("triage".to_string()), None] {
            let set = FlowSet::new(flows.clone()).unwrap().with_rest(rest.clone());
            assert!(set.warnings().is_empty(), "{rest:?}: {:?}", set.warnings());
        }
    }

    /// FH-4: the sample graph, resting on `triage`. After the customer confirms a return, the shop's
    /// answer picks the edge: a refusal (a shipped order) goes back to rest, an opened return goes on
    /// to the pickup, and an opened return for a customer who wants an exchange goes back to rest.
    #[tokio::test]
    async fn the_sample_returns_flow_routes_by_the_shop_s_answer() {
        let email = "jana.novakova@example.com";
        for (order, resolution, then) in [
            ("ZR-1002", None, "triage"),
            ("ZR-1001", None, "arrange_pickup"),
            ("ZR-1001", Some("exchange"), "triage"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            acme_with_samples(dir.path());
            std::fs::write(
                dir.path().join("config.toml"),
                "[[bots]]\nid = \"acme\"\nrest_flow = \"triage\"\n",
            )
            .unwrap();
            let args = serde_json::json!({ "order_number": order, "email": email, "reason": "too bitter" });
            let admin = Arc::new(super::super::Admin {
                root: dir.path().to_path_buf(),
                token: "the-token".into(),
                saving: Default::default(),
                is_set: crate::process_is_set(),
                hooks: Arc::new(crate::Standalone),
                chats: Chats::with_model(scripted_turns(vec![
                    vec![call("request_return", args)],
                    vec![call("confirm_pending", serde_json::json!({}))],
                ]))
                .with_classifier(always(0, 0, 1000)),
            });
            let returns = sample("returns");
            let mut details = vec![
                ("customer.email", email),
                ("order.number", order),
                ("return.reason", "too bitter"),
            ];
            details.extend(resolution.map(|r| ("return.resolution", r)));
            for (key, value) in details {
                set_by_hand(&admin, "graph", &returns, key, value).await;
            }
            let staged = turn_ok(&admin, "graph", &returns).await;
            assert_eq!(staged["after"]["on"], "returns", "{}", staged["steps"]);
            let out = turn_ok(&admin, "graph", &returns).await;
            let last = out["decisions"].as_array().unwrap().last().unwrap().clone();
            assert_eq!(
                (last["on"].as_str(), last["why"].as_str()),
                (Some(then), Some("handed_off")),
                "{order} {resolution:?}: {}",
                out["steps"]
            );
            assert_eq!(out["after"]["on"], then);
        }
    }
}
