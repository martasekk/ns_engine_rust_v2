#[derive(Debug, Clone, PartialEq, serde::Deserialize, Default)]
pub struct AppConfig {
    #[serde(default)]
    pub llm: LlmConfig,
    #[serde(default)]
    pub engine: EngineSection,
    #[serde(default)]
    pub persona: PersonaSection,
    #[serde(default)]
    pub store: StoreSection,
    #[serde(default, rename = "http_component")]
    pub http_components: Vec<nscomponents_std::http_tool::HttpToolConfig>,
    /// [library] — the shared persona and modules a bot uses unless its entry names its own, each
    /// named rather than copied. Resolved against `personas/` and
    /// `modules/` beside `config.toml` when the bots are loaded.
    #[serde(default)]
    pub library: LibrarySection,
    /// [templates] table: id = "text with {placeholders}".
    #[serde(default)]
    pub templates: std::collections::HashMap<String, String>,
    /// [groups] table: name = ["module", …] — which of this bot's
    /// modules a group of its people may reach.
    ///
    /// **Stored and not enforced.** Nothing reads this to filter anything
    /// yet; the old plan's Phase 8 owns the enforcement, where a
    /// group reaches a session through the token's `grants` claim. The hard
    /// part is named there and is not solved here: tools are registered once
    /// at assembly, so a per-session subset needs a filter the turn loop
    /// does not have. A second mechanism invented here would be one more way
    /// to say who may reach a tool than anybody can hold in their head.
    ///
    /// Ordered, so the page lists them the same way on every box.
    // Owner, 7 Dec (S5, answer 6): `[groups]` stays a key that parses and nothing reads; the
    // admin's group routes that wrote it are gone. Read only by the test that says it is inert.
    #[serde(default)]
    pub groups: std::collections::BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub evolution: EvolutionSection,
    #[serde(default)]
    pub memory: MemorySection,
    #[serde(default)]
    pub router: RouterSection,
    /// [models] — the local model service (nsmodels) the evaluation lane may
    /// use. Absent, or `enabled = false`, means nothing reaches for it.
    #[serde(default)]
    pub models: ModelsSection,
    /// [recall] — M8 §6 Phase 3. Everything here is inert without
    /// `[models] enabled`, because the store gets no encoder without it.
    #[serde(default)]
    pub recall: RecallSection,
    /// [pointer] — a desktop to drive, through the ns-pointer agent on it.
    /// Absent means no pointer actions are registered.
    #[serde(default)]
    pub pointer: Option<PointerSection>,
    /// [serve] — `ns-app serve`: where the TCP channel listens and which env
    /// var holds its token.
    #[serde(default)]
    pub serve: ServeSection,
    /// [admin] — where `ns-app serve` hosts the settings page (one-process plan C2a).
    #[serde(default)]
    pub admin: AdminSection,
    /// [auth] — the signing material for `auth = "jwt"` (plan A6): one key set for every web
    /// bot, a token's `bot` claim naming the bot (S4b).
    #[serde(default)]
    pub auth: AuthSection,
    /// [http] — the second way in: a browser's chat window, a request from a
    /// script, and every platform webhook. Absent, or with no `listen`,
    /// means the process serves the socket alone and exactly as before.
    #[serde(default)]
    pub http: HttpSection,
    /// [whatsapp] — the one WhatsApp business account, if there is one:
    /// one set of secrets for every bot, each bot listing the numbers it
    /// answers (`[[bots]] whatsapp_numbers`, S3). The endpoint they all
    /// arrive on is the process's and lives in `[http]`.
    #[serde(default)]
    pub whatsapp: Option<WhatsAppSection>,
    /// [telegram] — what every bot's Telegram bot shares (Telegram plan): the Bot API's address,
    /// and with no `[[bots]]` the variable holding the bot `local`'s token. Each listed bot names
    /// its own token (`[[bots]] telegram_token_env`).
    #[serde(default)]
    pub telegram: Option<TelegramSection>,
    /// [chat] — buttons, choice lists and forms in replies (chat-elements plan). The switch and the
    /// words are Shared's, and a `[[bots]]` entry may set its own (`chat.elements = true`).
    #[serde(default)]
    pub chat: ChatSection,
    /// The flow `[library] flow` names, loaded and validated by `bots::resolve_library`. Never read
    /// from the file itself.
    #[serde(skip)]
    pub resolved_flow: Option<nscore::flow::FlowDef>,
    /// `[datastore]` — the searchable catalogue every bot searches (public datastore
    /// plan, DS-7). Read by `nsdatastore::DatastoreConfig` and never by serde
    /// here, so the importer and the chatbot cannot read one section two ways
    /// (Q12); filled in by `bots::load_bots`, like
    /// `resolved_flow`. `None` means no catalogue tools.
    #[serde(skip)]
    pub datastore: Option<nsdatastore::DatastoreConfig>,
    /// `[[bots]]` — the bots this one deployment runs, each a voice and a flow over the shared
    /// sections (S3). Empty means one bot, `local`, built from this file
    /// alone. Resolved by `bots::load_bots`.
    #[serde(default)]
    pub bots: Vec<BotSection>,
    /// config.toml's `[llm]`, kept when a bot's own `model` replaced the emitter's in `llm`
    /// (S5b). Never read from the file: `bots::load_bots` fills it. Read
    /// through [`AppConfig::shared_llm`] by what serves every bot on one account: the store's
    /// hosted encoder and the judge.
    #[serde(skip)]
    pub shared_llm: Option<LlmConfig>,
}

/// One `[[bots]]` entry: what one bot sets for itself. A field left out takes this file's value
/// (`[library]`, `[persona] text`); `modules`, when given, replaces `[library] modules`.
///
/// `deny_unknown_fields`, so a bot cannot carry a section that is the process's (`[store]`,
/// `[auth]`, …) and would then be silently ignored. The seven overlay tables (`llm`, `engine`,
/// `memory`, `evolution`, `router`, `chat`, `templates`) hold the bot's own value of a setting
/// listed in [`crate::bots::BOT_OVERRIDES`], laid over the shared section by `bots::bot_app`.
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BotSection {
    /// `[A-Za-z0-9_-]{1,64}`, unique ignoring ASCII case: it names the bot's learned and ledger
    /// files.
    pub id: String,
    /// `personas/<name>.md`, in place of `[library] persona`.
    #[serde(default)]
    pub persona: Option<String>,
    /// The bot's own persona text. Beats its `persona`.
    #[serde(default)]
    pub persona_text: Option<String>,
    /// `flows/<name>/` in the shared library, in place of `[library] flow`.
    #[serde(default)]
    pub flow: Option<String>,
    /// In place of `[library] rest_flow`; read only by the admin test chat.
    #[serde(default)]
    pub rest_flow: Option<String>,
    /// Replaces `[library] modules` (`[]` means none).
    #[serde(default)]
    pub modules: Option<Vec<String>>,
    /// The Meta `phone_number_id`s this bot answers, with the shared `[whatsapp]` secrets. A
    /// number belongs to one bot.
    #[serde(default)]
    pub whatsapp_numbers: Vec<String>,
    /// The variable holding this bot's Telegram bot token (Telegram plan): one Telegram bot per
    /// bot, and a variable named by one bot only. Blank or absent: not on Telegram.
    #[serde(default)]
    pub telegram_token_env: Option<String>,
    /// Whether a web or TCP token may name this bot. `false` for a bot reached only by WhatsApp.
    #[serde(default = "default_true")]
    pub web: bool,
    /// `"model-id"` or `"provider:model-id"`, in place of `[llm.emitter] model` for this bot
    /// only (S5b). Blank is no model. The summarizer follows it unless `[llm.summarizer] model`
    /// is set; `NS_MODEL` still overrides it.
    #[serde(default)]
    pub model: Option<String>,
    /// A label for the admin page (owner, 7 Dec: renaming a bot changes only this). Blank shows
    /// the id. Never sent to the model, so a customer never sees it: the persona says what the bot
    /// calls itself. The id, which names its files, sessions and tokens, never changes.
    #[serde(default)]
    pub name: Option<String>,
    /// The bot's own `[llm]` keys (`llm.provider`, `llm.api_key_env`, `llm.emitter.reasoning`, …),
    /// kept as written so a key left out is told from a default. Setting an account key gives
    /// the bot its own provider account (`bots::bot_app`).
    #[serde(default)]
    pub llm: Option<toml::Table>,
    /// The bot's own `[engine]` keys, as written.
    #[serde(default)]
    pub engine: Option<toml::Table>,
    /// The bot's own `[memory]` keys, as written; the store-wide ones stay Shared's.
    #[serde(default)]
    pub memory: Option<toml::Table>,
    /// The bot's own `[evolution]` keys, as written.
    #[serde(default)]
    pub evolution: Option<toml::Table>,
    /// The bot's own `[router]` keys, as written. A list replaces Shared's whole list.
    #[serde(default)]
    pub router: Option<toml::Table>,
    /// The bot's own `[chat]` keys, as written.
    #[serde(default)]
    pub chat: Option<toml::Table>,
    /// The bot's own `[templates]`, as written: each id replaces or adds to Shared's.
    #[serde(default)]
    pub templates: Option<toml::Table>,
}

/// The startup line for a catalogue behind the router: the chat tier carries
/// only `[router] chat_tools`, so a question asked as chat never sees search.
pub(crate) const DATASTORE_ROUTER_NOTE: &str =
    "datastore: [router] enabled = true, so search_products, \
     get_product and search_info are not offered on chat-tier turns; set [router] enabled = false \
     to offer them on every turn.";

/// [http] — `ns-app serve`'s HTTP endpoint (`nschannel_http`): the way in
/// for anything that is not a raw socket.
///
/// Process-owned in its entirety, for the reason `[serve] listen` is: one
/// port belongs to the process however many bots arrive on it, and a
/// bot that could move it could take another bot's callers.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct HttpSection {
    /// `host:port`, or empty for "do not open it at all" — which is the
    /// default, so a config written before this key existed serves exactly
    /// what it served before.
    #[serde(default)]
    pub listen: String,
    /// Whether a non-loopback `listen` is meant. Off, a bind to one is
    /// refused at startup: there is no TLS here, and terminating it belongs
    /// in front of this process.
    #[serde(default)]
    pub allow_remote: bool,
    #[serde(default = "default_http_max_connections")]
    pub max_connections: usize,
    /// How long a caller has to send its first line, or its hello once
    /// upgraded.
    #[serde(default = "default_hello_timeout_ms")]
    pub hello_timeout_ms: u64,
    /// How long `POST /v1/messages` holds a request open waiting for the
    /// turn's reply before it answers 504.
    #[serde(default = "default_reply_timeout_ms")]
    pub reply_timeout_ms: u64,
    /// The most a request body may be; a webhook batch is the large case.
    #[serde(default = "default_max_body_bytes")]
    pub max_body_bytes: usize,
    /// Which browser origins may call the JSON route and open a chat
    /// window. Empty means none, which is right for a page served beside
    /// this process; `["*"]` means any, which is what a widget embedded on
    /// customer sites needs.
    #[serde(default)]
    pub origins: Vec<String>,
    /// The file of answered platform message ids kept before the store's
    /// inbox replaced it (WhatsApp plan D7). serve reads it once, at start,
    /// into an empty inbox, so a redelivery of one is not run again; after
    /// that it is not read and can be deleted. Empty: nothing to read.
    #[serde(default = "default_seen_path")]
    pub seen_path: String,
    /// The env var holding the token a platform echoes during its one-off
    /// verification handshake. One per process, because the endpoint is.
    #[serde(default)]
    pub whatsapp_verify_token_env: String,
    /// The address platforms reach this process at, behind whatever terminates TLS in front of
    /// it (`https://bot.example.com`). Serve tells Telegram to deliver to
    /// `<public_url>/hooks/telegram` (Telegram plan). Empty: Telegram stays closed.
    #[serde(default)]
    pub public_url: String,
}

impl Default for HttpSection {
    fn default() -> Self {
        Self {
            listen: String::new(),
            allow_remote: false,
            max_connections: default_http_max_connections(),
            hello_timeout_ms: default_hello_timeout_ms(),
            reply_timeout_ms: default_reply_timeout_ms(),
            max_body_bytes: default_max_body_bytes(),
            origins: Vec::new(),
            seen_path: default_seen_path(),
            whatsapp_verify_token_env: String::new(),
            public_url: String::new(),
        }
    }
}

impl HttpSection {
    /// Whether this process opens the endpoint at all.
    pub fn enabled(&self) -> bool {
        !self.listen.trim().is_empty()
    }
}

/// [whatsapp] — the one WhatsApp business account every bot's numbers use.
///
/// Every secret is named rather than held, exactly as the provider keys and
/// the serve token are: a repository is not where an access token lives.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct WhatsAppSection {
    /// Meta's id for the business number. What a delivery is routed to this
    /// bot by, and the only thing in the payload that says so. Left out
    /// when `[[bots]]` exists: each bot lists its own `whatsapp_numbers`.
    #[serde(default)]
    pub phone_number_id: String,
    /// The env var holding the token replies are sent with.
    pub access_token_env: String,
    /// The env var holding the app secret deliveries are signed with.
    pub app_secret_env: String,
    // No `session_salt_env` since WhatsApp plan N14: a customer is their
    // business-scoped id. A file that still names it loads, and the key is
    // ignored, as this section ignores every key it does not know.
    /// The Graph API version replies go to.
    #[serde(default = "default_graph_version")]
    pub graph_version: String,
}

/// [models] — the local CPU model service, for the evaluation lane only
/// (M8 T0.3).
///
/// `~/models` (nsmodels) serves embeddings and a cross-encoder reranker on
/// loopback, warm, because a cold load is ~30 s and a per-call subprocess is
/// a thousand times the cost of a warm request. What it is here for is the
/// free tier: `openrouter/free` allows about fifty requests a day, and an
/// evaluation lane that spends one of them per graded turn competes with the
/// work it is grading.
///
/// What it may not be is a decision. M6 §13 stands unchanged — no model in
/// the guard chain and no model-decided applies — and a local model does not
/// acquire an exception by being free. Its output enters as a signal and
/// becomes a gate only on a measured true-positive rate, which is what
/// `evaluator_min_kappa` will be for.
///
/// Off by default, and a service that is not answering degrades the lane
/// rather than failing it: this is the behaviour `adgen-eval::local_vision`
/// and `ns-pointerd`'s OCR tools already have, and it is why they stay usable
/// on a machine where the server is not always up.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct ModelsSection {
    /// Whether anything may call the service at all.
    #[serde(default)]
    pub enabled: bool,
    /// Where it listens. 7374 is nsmodels' own default, one past
    /// `ns-pointerd`'s 7373.
    #[serde(default = "default_models_base_url")]
    pub base_url: String,
    /// How long one request may take before the signal is counted
    /// unavailable. Short on purpose: the pass runs while the harness waits
    /// for the next message, and a hung scorer would hold that wait open.
    #[serde(default = "default_models_timeout_ms")]
    pub timeout_ms: u64,
    /// Cosine at or above which a follow-up is the same question again
    /// (M8 T2.3).
    ///
    /// **Chosen on the development half of `nstestkit::grading` and nowhere
    /// else** — `ns-app grade --sweep` is what picks it, and the flag refuses
    /// to run against the held-out half. A cut fitted on the data a number is
    /// quoted from is the failure the 2026 transfer audit measured at 0.172
    /// AUROC of regret.
    #[serde(default = "default_reask_cosine")]
    pub reask_cosine: f32,
    /// Cross-encoder score below which the reply is not about the question.
    /// Chosen the same way, on the same half.
    #[serde(default = "default_relevance_cut")]
    pub relevance_cut: f32,
    /// Not-yet-graded turns one evolution pass may grade (M8 T2.8, M9 T1.3).
    ///
    /// It lives under `[models]` rather than in an `[eval]` section of its
    /// own because that is what the budget is *about*: grading is only
    /// expensive when a scorer is dialled, and the scorer is configured
    /// here. A graded turn is remembered by its `Graded` event, so this pays
    /// for new turns only — a second pass over the same log grades nothing.
    #[serde(default = "default_evaluate_budget_turns")]
    pub evaluate_budget_turns: u32,
    /// Cohen's κ an evaluator must reach against the symbolic proxies before
    /// the notes gate will act on its grades (M8 T2.7, M10 T5.3).
    ///
    /// Under it the scorer still runs and every grade it produces is still
    /// recorded — it contributes observations and no candidates, which is
    /// exactly what a paid judge below threshold gets. 0.4 is the bottom of
    /// Landis–Koch's "moderate" band, and it is a floor rather than a
    /// target: the lane's own held-out numbers (M8 §Results: symbolic 0.501,
    /// local 0.628, local-vs-symbolic 0.466) sit above it, so a scorer that
    /// falls under it has moved.
    #[serde(default = "default_evaluator_min_kappa")]
    pub evaluator_min_kappa: f64,
    /// The paid offline judge (M11 T1.3): a model id for
    /// `nsevolution::client_eval::ClientEvaluator`, or unset.
    ///
    /// **Unset is not a disabled feature, it is the absence of one.** With no
    /// id here `ClientEvaluator::for_model` returns `None` and nothing is
    /// constructed, so the idle pass spends exactly the requests it spent
    /// before — zero. Set it and one request is spent per newly-graded turn,
    /// capped by `evaluate_budget_turns` and paid once per turn ever, because
    /// a graded turn is remembered by its `Graded` event.
    ///
    /// It is under `[models]` beside `evaluate_budget_turns` and
    /// `evaluator_min_kappa` rather than under `[llm]` with the roles,
    /// because it is not a role: it never runs in a turn, never enters the
    /// guard chain, and its output is κ-gated like every other evaluator's.
    /// The endpoint and key it dials are the emitter's, so naming a judge
    /// needs no second provider block.
    #[serde(default)]
    pub judge_model: Option<String>,
}

impl Default for ModelsSection {
    fn default() -> Self {
        Self {
            enabled: false,
            base_url: default_models_base_url(),
            timeout_ms: default_models_timeout_ms(),
            reask_cosine: default_reask_cosine(),
            relevance_cut: default_relevance_cut(),
            evaluate_budget_turns: default_evaluate_budget_turns(),
            evaluator_min_kappa: default_evaluator_min_kappa(),
            judge_model: None,
        }
    }
}

/// [recall] — the hybrid retrieval path (M8 §6, M10 P3).
///
/// Every value here is measured rather than chosen, and the measurements are
/// in M8 §6's table. The one thing to keep in mind while touching them is
/// the finding that contradicts the intuition: with bge-m3 **wider is
/// worse**. Coarse-10 → rerank missed 8% of paraphrases at 509 ms; k = 20,
/// 30 and 48 all missed 17% at two to four times the cost. Every candidate
/// past the tenth is another chance for the cross-encoder to promote a
/// distractor.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct RecallSection {
    /// Whether recall may take the hybrid path at all. Off by default, as
    /// M8 §8 writes it, and never read outside the `Task`/`Deep` tier.
    #[serde(default)]
    pub hybrid: bool,
    /// Candidates each arm contributes before rank fusion.
    #[serde(default = "default_coarse_k")]
    pub coarse_k: usize,
    /// How long the whole hybrid path may take before it gives up and
    /// returns the lexical list it already has (M8 T3.5).
    ///
    /// 800 ms against a 509 ms measured round trip: enough headroom for a
    /// cold cache and a busy box, and short enough that the fallback is a
    /// fallback rather than a formality. A recall that would hold a turn is
    /// worth less than a worse recall that does not.
    #[serde(default = "default_rerank_budget_ms")]
    pub rerank_budget_ms: u64,
    /// The embedder's name, recorded beside every stored vector so a model
    /// change invalidates the index rather than mixing two geometries in it.
    ///
    /// `--model quality` is bge-m3, and M8 §6 is explicit that this is the
    /// one to serve: the nsmodels default is chosen for throughput, and this
    /// is a recall problem. Change this key *and* the flag together, or the
    /// stored vectors will claim a model that did not write them.
    #[serde(default = "default_embed_model")]
    pub embed_model: String,
    /// Which service answers the hybrid path's two model calls: `"local"`
    /// (nsmodels on loopback, configured under `[models]`) or `"remote"`
    /// (the `[llm]` provider's `/v1/embeddings` and `/v1/rerank`). Resolved
    /// by [`RecallSection::encoder`].
    ///
    /// `"remote"` needs no model service on this machine and reads
    /// `embed_model` and `rerank_model` as the provider's ids. With `hybrid`
    /// on it sends to the provider every stored fact, every user message,
    /// every reply and every session digest (the store embeds them all, the
    /// last three in the idle pass), and every `Task`/`Deep` question. With
    /// `hybrid` off it sends nothing: `models::recall_encoder` builds no
    /// hosted encoder.
    #[serde(default = "default_recall_encoder")]
    pub encoder: String,
    /// The provider's id of the reranker, e.g. `mongodb/rerank-2.5-lite`.
    /// Read only with `encoder = "remote"`, which does not start without it:
    /// nsmodels serves the one reranker it was started with.
    #[serde(default)]
    pub rerank_model: Option<String>,
}

impl Default for RecallSection {
    fn default() -> Self {
        Self {
            hybrid: false,
            coarse_k: default_coarse_k(),
            rerank_budget_ms: default_rerank_budget_ms(),
            embed_model: default_embed_model(),
            encoder: default_recall_encoder(),
            rerank_model: None,
        }
    }
}

/// Where the hybrid path's embedder and reranker run, with what the choice
/// needs to be usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecallEncoder {
    /// nsmodels on loopback. The default, and the only choice before this
    /// key existed.
    Local,
    /// The `[llm]` provider, with the two model ids it is asked for.
    Remote {
        embed_model: String,
        rerank_model: String,
    },
}

impl RecallSection {
    /// `[recall] encoder`, resolved. Err says what is wrong, for the line
    /// that reports it.
    ///
    /// The two refusals for `"remote"` exist because the store turns every
    /// encoder failure into its lexical list without a word. A model id the
    /// provider does not know would therefore look exactly like a hybrid
    /// path that found nothing to add, on every search, for as long as the
    /// process runs.
    pub fn encoder(&self) -> Result<RecallEncoder, String> {
        match self.encoder.as_str() {
            "local" => Ok(RecallEncoder::Local),
            "remote" => {
                let rerank_model = self
                    .rerank_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|m| !m.is_empty())
                    .ok_or_else(|| {
                        "[recall] encoder = \"remote\" needs rerank_model = \"…\", the \
                         provider's id of a reranker (e.g. \"mongodb/rerank-2.5-lite\")"
                            .to_string()
                    })?;
                let embed_model = self.embed_model.trim();
                if embed_model.is_empty() || embed_model == default_embed_model() {
                    return Err(format!(
                        "[recall] encoder = \"remote\" needs embed_model set to the provider's \
                         id of an embedder (e.g. \"baai/bge-m3\"); {:?} is the name nsmodels uses",
                        self.embed_model
                    ));
                }
                Ok(RecallEncoder::Remote {
                    embed_model: embed_model.to_string(),
                    rerank_model: rerank_model.to_string(),
                })
            }
            other => Err(format!(
                "[recall] encoder must be \"local\" or \"remote\", got {other:?}"
            )),
        }
    }
}

/// Ten, and the number has a table behind it. See [`RecallSection`].
fn default_coarse_k() -> usize {
    10
}
fn default_rerank_budget_ms() -> u64 {
    800
}
fn default_embed_model() -> String {
    "bge-m3".into()
}
fn default_recall_encoder() -> String {
    "local".into()
}
fn default_embed_backfill_batch() -> usize {
    64
}
fn default_embed_backfill_batches() -> usize {
    16
}

/// 40, the same number `probe_budget_turns` uses. One idle pass, one budget
/// of the same order: the two lanes compete for the same wait.
fn default_evaluate_budget_turns() -> u32 {
    40
}

/// The bottom of Landis–Koch's "moderate" band. See
/// [`ModelsSection::evaluator_min_kappa`].
fn default_evaluator_min_kappa() -> f64 {
    0.4
}

fn default_models_base_url() -> String {
    "http://127.0.0.1:7374".into()
}

/// Swept on the development half, 2026-09-09: the exact value the sweep
/// picked, not a rounded one. Rounding a fitted cut changes the setting and
/// quietly makes the held-out number a measurement of something else.
fn default_reask_cosine() -> f32 {
    0.627_304_9
}
/// Likewise. Small because the cross-encoder emits a probability, not a
/// logit, and an off-topic reply scores very near zero: the development half
/// put the median at 0.050 and the 25th percentile at 0.001.
fn default_relevance_cut() -> f32 {
    0.000_484_392
}
fn default_models_timeout_ms() -> u64 {
    2000
}

/// [router] — the cue lists that decide a turn's tier (M7 Phase 3).
///
/// Configuration rather than code because the lists are exactly what the
/// evolution pass should be able to propose an addition to and gate: a
/// `Misrouted` signature names the message that routed wrong, and a cue is
/// the smallest patch that fixes it.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct RouterSection {
    /// Off means every turn is `Task` — the whole legal set, the whole
    /// context, exactly as the engine behaved before the router existed.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Words that mean the answer is probably outside the window, so the
    /// engine should search before proposing rather than spend an iteration
    /// being asked to.
    #[serde(default)]
    pub recall_cues: Vec<String>,
    /// Words that mean something is to be done, so the tools must be legal.
    #[serde(default)]
    pub task_cues: Vec<String>,
    /// M10 T2.1/T2.3: `"full"` (the default) or `"adaptive"`. `full` sends
    /// every registered tool the tier allows, exactly as before this knob
    /// existed; `adaptive` sends the tool groups the message's own cues name
    /// and lets an `IllegalAction` widen the set for the rest of the turn.
    ///
    /// Default stays `full` until the live escalation rate holds under 5 per
    /// 100 proposals (`ns-app budget`'s `rejections by reason`), whatever
    /// the eval numbers say.
    #[serde(default)]
    pub depth: Option<String>,
    /// M12 T2.1: the named cheap tools a `chat` turn may carry, each one only
    /// when its own cue fires. An empty list is the off switch — no tools on
    /// chat, which is how the tier behaved before this knob existed.
    ///
    /// Unlike the cue lists above, empty here means empty: the whole point of
    /// writing `chat_tools = []` is to take the tools back off a chat turn,
    /// and a "keep the built-in one" reading would make that impossible.
    #[serde(default = "default_chat_tools")]
    pub chat_tools: Vec<String>,
}

impl Default for RouterSection {
    fn default() -> Self {
        Self {
            enabled: true,
            recall_cues: Vec::new(),
            task_cues: Vec::new(),
            depth: None,
            chat_tools: default_chat_tools(),
        }
    }
}

/// `get_time` and nothing else: the defect M11 recorded is the time question,
/// the tool is one schema and it reads a clock. Anything that touches the
/// desktop belongs to a tier that budgeted for it.
fn default_chat_tools() -> Vec<String> {
    vec!["get_time".to_string()]
}

impl RouterSection {
    /// Empty lists mean "keep the built-in ones", not "no cues": a `[router]`
    /// section written to set `enabled` should not silently disarm the
    /// routing it just switched on.
    pub fn router(&self) -> nsengine::router::KeywordRouter {
        let mut r = nsengine::router::KeywordRouter::default();
        if !self.recall_cues.is_empty() {
            r.recall_cues = self.recall_cues.clone();
        }
        if !self.task_cues.is_empty() {
            r.task_cues = self.task_cues.clone();
        }
        // Resolved and reported at startup by `depth()`, which is what the
        // composition root calls first; an unreadable value never gets this
        // far, and if it somehow did, the default is today's behaviour.
        r.depth = self.depth().unwrap_or_default();
        // Taken as written, empty included: see `chat_tools`.
        r.chat_tools = self.chat_tools.clone();
        r
    }

    /// `[router] depth`, resolved. Err carries the message a startup error
    /// should print, the same shape `[llm] schema_profile` uses.
    pub fn depth(&self) -> Result<nscore::Depth, String> {
        match self.depth.as_deref() {
            None => Ok(nscore::Depth::Full),
            Some(s) => nscore::Depth::parse(s).map_err(|e| format!("[router] {e}")),
        }
    }
}

/// [pointer] — where the ns-pointer agent listens and which env var holds
/// its token. The token never goes in the file, for the same reason the
/// provider keys do not.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct PointerSection {
    /// `host:port` of the agent, reachable from this process. The agent
    /// binds loopback unless told `allow_remote`, so a remote address means
    /// it was started to accept one.
    pub addr: String,
    #[serde(default = "default_pointer_token_env")]
    pub token_env: String,
    /// Whether to read the agent's compose box, so the person at that machine
    /// can talk back mid-task. On by default: the service answers from memory
    /// on loopback, and an agent that does not offer it costs one refused
    /// connection and a warning.
    #[serde(default = "default_true")]
    pub messages: bool,
    /// `host:port` of the messages service. Unset means the agent's default,
    /// which is the pointer port plus one.
    #[serde(default)]
    pub messages_addr: Option<String>,
}

fn default_pointer_token_env() -> String {
    "NS_POINTER_TOKEN".into()
}

impl PointerSection {
    pub fn token(&self, lookup: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        lookup(&self.token_env)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }

    /// Where the messages service is, or `None` when it is switched off or
    /// the pointer address is too odd to derive one from.
    ///
    /// The agent puts the two services one port apart, so deriving costs the
    /// owner nothing in the normal case and `messages_addr` is there for when
    /// it is not the normal case.
    pub fn messages_target(&self) -> Option<String> {
        if !self.messages {
            return None;
        }
        if let Some(explicit) = &self.messages_addr {
            return Some(explicit.clone());
        }
        // Rightmost colon: an IPv6 literal has its own.
        let (host, port) = self.addr.rsplit_once(':')?;
        let port: u16 = port.parse().ok()?;
        Some(format!("{host}:{}", port.checked_add(1)?))
    }
}

/// Where the settings page listens when `config.toml` does not say, or cannot be read: the address
/// `ns-app admin` has always defaulted to (one-process plan 3d).
pub const DEFAULT_ADMIN_LISTEN: &str = "127.0.0.1:7777";

/// [admin] — the settings page `ns-app serve` hosts on its own socket (one-process plan C2a).
/// Loopback only, with no `allow_remote`: the page edits credentials and has no TLS.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct AdminSection {
    /// `host:port` the page listens on. Bound once at start, so a change takes a restart.
    #[serde(default = "default_admin_listen")]
    pub listen: String,
}

fn default_admin_listen() -> String {
    DEFAULT_ADMIN_LISTEN.into()
}

impl Default for AdminSection {
    fn default() -> Self {
        Self {
            listen: default_admin_listen(),
        }
    }
}

impl AdminSection {
    /// The page's address as `config.toml`'s text says it, read on its own so that a mistake
    /// elsewhere in the file does not move the page: `[admin] listen` when the text is TOML and
    /// that key is a string, [`DEFAULT_ADMIN_LISTEN`] otherwise (a syntax error, no such key).
    pub fn listen_of(toml_text: &str) -> String {
        toml::from_str::<toml::Table>(toml_text)
            .ok()
            .and_then(|table| {
                table
                    .get("admin")?
                    .get("listen")?
                    .as_str()
                    .map(str::to_string)
            })
            .unwrap_or_else(default_admin_listen)
    }
}

/// [serve] — `ns-app serve`: the TCP channel (`nschannel_tcp`) that carries
/// many conversations at once, one session per connection (multi-conversation
/// plan Phase 3). The token never goes in the file, for the same reason the
/// provider keys and the pointer's do not.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct ServeSection {
    /// `host:port` to listen on. Loopback unless `allow_remote`.
    #[serde(default = "default_serve_listen")]
    pub listen: String,
    /// The env var holding the token every client presents in its first
    /// line. Unset or blank means `serve` refuses to start.
    #[serde(default = "default_serve_token_env")]
    pub token_env: String,
    /// Connections at once, machine-wide; the next one is closed at accept.
    #[serde(default = "default_serve_max_connections")]
    pub max_connections: usize,
    /// Whether a non-loopback `listen` is meant. Off, a bind to one is
    /// refused at startup: the channel has no auth beyond the token and no
    /// TLS, so on the network it would be the whole conversation in clear.
    #[serde(default)]
    pub allow_remote: bool,
    /// How a client proves who it is (plan A6). `shared` is today's single
    /// token in `token_env` and is the default, so a config written before
    /// this key existed behaves exactly as it did.
    #[serde(default)]
    pub auth: AuthMode,
    /// How long a connection has to send its hello before it is dropped. A
    /// socket that opens and then says nothing costs a task and a slot.
    #[serde(default = "default_hello_timeout_ms")]
    pub hello_timeout_ms: u64,
}

/// How `serve` decides who a client is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthMode {
    /// One token for everyone, from `[serve] token_env`. It proves the
    /// caller read an env var and nothing else, so it is loopback only.
    #[default]
    Shared,
    /// A signed HS256 token per person, verified against `[auth]`.
    Jwt,
}

/// `[chat]`: whether this bot's replies may carry elements, and the engine's own words on them.
///
/// `elements` is off by default (C-D10): off, the engine offers nothing and reads every answer as
/// text, so the log stays readable by a binary from before the elements existed. The labels are
/// checked as they are read, so a label over 20 characters stops the bot at load, whichever
/// way its config arrives (the base file, an overlay, a settings-page save).
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
pub struct ChatSection {
    #[serde(default)]
    pub elements: bool,
    #[serde(default, deserialize_with = "checked_labels")]
    pub labels: nscore::chat::Labels,
}

fn checked_labels<'de, D>(d: D) -> Result<nscore::chat::Labels, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let labels = <nscore::chat::Labels as serde::Deserialize>::deserialize(d)?;
    labels
        .check()
        .map_err(|(name, bad)| serde::de::Error::custom(format!("[chat.labels] {name}: {bad}")))?;
    Ok(labels)
}

/// [auth] — the signing material `auth = "jwt"` verifies against: one key
/// set for every web bot (S3), a token's `bot` claim naming the bot it reaches.
///
/// The keys themselves are never in the file, for the reason no other
/// credential here is: `signing_key_envs` names the variables they are read
/// from. Two names mean a rotation is in progress — the first is what tokens
/// are signed with now, the second the key it replaced, still accepted until
/// everything minted under it has expired.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Deserialize)]
pub struct AuthSection {
    /// One or two env var names, current first. Empty under `auth = "jwt"`
    /// is a named startup refusal rather than a process that accepts nothing.
    #[serde(default)]
    pub signing_key_envs: Vec<String>,
    /// Tokens issued before this Unix second are refused however well
    /// signed: the way to revoke everything minted up to a
    /// breach. 0 means no floor.
    #[serde(default)]
    pub iat_floor: u64,
}

impl AuthSection {
    /// The keys, in the order they are tried. A variable that is named and
    /// unset is the operator's mistake rather than an invitation to run on
    /// one fewer key, so it comes back as its own name for the refusal to
    /// print.
    pub fn signing_keys(
        &self,
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Vec<Vec<u8>>, String> {
        let mut keys = Vec::new();
        for name in &self.signing_key_envs {
            let value = lookup(name)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
                .ok_or_else(|| name.clone())?;
            keys.push(value.into_bytes());
        }
        Ok(keys)
    }
}

fn default_serve_listen() -> String {
    "127.0.0.1:7375".into()
}

fn default_serve_token_env() -> String {
    "NS_SERVE_TOKEN".into()
}

fn default_serve_max_connections() -> usize {
    8
}

fn default_hello_timeout_ms() -> u64 {
    5_000
}

fn default_http_max_connections() -> usize {
    256
}

/// Two minutes: longer than a turn, shorter than any client's patience.
fn default_reply_timeout_ms() -> u64 {
    120_000
}

fn default_max_body_bytes() -> usize {
    256 * 1024
}

fn default_seen_path() -> String {
    "ns-webhooks-seen.tsv".into()
}

/// [telegram] — shared by every bot's Telegram bot (Telegram plan).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct TelegramSection {
    /// The variable holding the bot `local`'s token, with no `[[bots]]`. Left out when `[[bots]]`
    /// exists: each bot names its own `telegram_token_env`.
    #[serde(default)]
    pub token_env: String,
    /// The Bot API's address: Telegram's own unless a local Bot API server is run.
    #[serde(default = "default_telegram_api_base")]
    pub api_base: String,
}

pub fn default_telegram_api_base() -> String {
    nschannel_http::telegram::DEFAULT_API_BASE.into()
}

pub fn default_graph_version() -> String {
    nschannel_http::whatsapp::DEFAULT_GRAPH_VERSION.into()
}

impl Default for ServeSection {
    fn default() -> Self {
        Self {
            listen: default_serve_listen(),
            token_env: default_serve_token_env(),
            max_connections: default_serve_max_connections(),
            allow_remote: false,
            auth: AuthMode::Shared,
            hello_timeout_ms: default_hello_timeout_ms(),
        }
    }
}

impl ServeSection {
    /// The token, or `None` when the variable is unset or blank.
    pub fn token(&self, lookup: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        lookup(&self.token_env)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    }
}

/// [memory] — working memory sizes (M6 spec §4, §10).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct MemorySection {
    /// Completed turns rendered verbatim into both model contexts.
    #[serde(default = "default_window_turns")]
    pub window_turns: usize,
    /// Whole rendered turn record, characters.
    #[serde(default = "default_record_max_chars")]
    pub record_max_chars: usize,
    /// Each action line and the reply inside a record, characters.
    #[serde(default = "default_line_max_chars")]
    pub line_max_chars: usize,
    /// Standing facts shown to both models per turn.
    #[serde(default = "default_facts_in_context")]
    pub facts_in_context: usize,
    /// Flag and regenerate once a reply that states numbers, quotes or
    /// names absent from everything the model was shown (M6 §4.5).
    #[serde(default = "default_true")]
    pub reply_grounding_check: bool,
    /// Reporting threshold for `ReplyEchoed`: a reply at or over this
    /// fraction of one verbatim run out of its own prompt is logged and then
    /// sent as-is. Measured, never acted on (plan §8). Rides the
    /// `reply_grounding_check` gate; above 1.0 nothing is logged.
    #[serde(default = "default_max_echo_ratio")]
    pub max_echo_ratio: f32,
    /// "flag" stores an ungrounded remembered value at half confidence;
    /// "never" refuses it (M6 §6.3).
    #[serde(default = "default_remember_residual")]
    pub remember_residual: String,
    /// Keys with these prefixes are always shown, newest first (M6 §6.5).
    #[serde(default = "default_pinned_prefixes")]
    pub pinned_prefixes: Vec<String>,
    #[serde(default = "default_pinned_max")]
    pub pinned_max: usize,
    /// Facts lexically relevant to the current message (M6 §6.5).
    #[serde(default = "default_relevant_max")]
    pub relevant_max: usize,
    /// M9 T3.1 — the activation prior's weight `w` in
    /// `hits + w · ln(1 + uses) · exp(−Δdays / half_life)`, and the same `w`
    /// on `search_turns`' recency term.
    ///
    /// **Default 0.0, which is pre-M9 ranking exactly.** vstash's negative
    /// result on BEIR is why a recency×frequency prior ships off; T3.3's
    /// suites at `w ∈ {0, 0.5, 1}` are what may move it, not taste.
    #[serde(default = "default_activation_weight")]
    pub activation_weight: f32,
    /// M9 T5.2 — lines appended to the summarizer's system prompt after the
    /// fixed-field instructions, as `Guidelines:` bullets.
    ///
    /// **Default empty, which is the pre-M9 prompt byte for byte.** Meant to
    /// be hand-filled from graded summary failures; `--ablate summary` is
    /// blind to it until a fixture carries a summary, so it ships unmeasured
    /// and off rather than pre-populated on taste.
    #[serde(default)]
    pub summary_guidelines: Vec<String>,
    /// Days for the fact term to halve (M9 T3.1). The turn term's half-life
    /// is a constant in turns (`nscore::RECENCY_HALF_LIFE_TURNS`): a turn
    /// number is not a clock.
    #[serde(default = "default_activation_half_life_days")]
    pub activation_half_life_days: f32,
    /// Obligations extracted from one user message (M9 T2.1); 0 renders no
    /// block.
    #[serde(default = "default_obligations_max")]
    pub obligations_max: usize,
    /// Regenerate a reply once when an `answer:` obligation went
    /// unaddressed (M9 T2.1). Off until T0.4's ablation arm has priced the
    /// block: the block renders whatever this says.
    #[serde(default)]
    pub obligation_check: bool,
    /// Guidance notes rendered into either context, at most (M9 T2.2).
    #[serde(default = "default_guidance_max")]
    pub guidance_max: usize,
    /// Skip guidance notes learned on another emitter model (M12 T3.2). Off,
    /// because a note learned before the field carries no model and is kept
    /// either way: the knob is for a deployment that changed emitters and
    /// wants the old model's notes to stop steering the new one.
    #[serde(default)]
    pub archive_foreign_notes: bool,
    /// Days without use before a fact goes cold (M6 §6.2).
    #[serde(default = "default_fact_stale_days")]
    pub fact_stale_days: u64,
    /// M9 T4.4: model calls a fact must have been rendered into before zero
    /// credits count as evidence against it. Beside `fact_stale_days` because
    /// it is the same kind of knob — when a fact stops earning its place —
    /// and the evolution pass applies both.
    #[serde(default = "default_fitness_min_exposures")]
    pub fitness_min_exposures: u32,
    /// Whether the fitness signal demotes to cold or only reports the set it
    /// would demote. **Off**, and staying off for one release: the rule is
    /// that fitness reports before it demotes (plan §P4).
    #[serde(default)]
    pub fitness_demote: bool,
    /// How many of a turn's own tool outcomes stay verbatim in the prompt
    /// (M7 T1.3). Older ones fold into one counted line; refusals never
    /// fold. 0 turns the fold off.
    #[serde(default = "default_trace_verbatim_lines")]
    pub trace_verbatim_lines: usize,
    /// How many characters of one tool result reach the prompt before the
    /// clip leaves a handle in its place (M7 T1.1, settable since M8 T0.2).
    /// The right value depends on the tools a deployment runs: a control
    /// tree and a two-line shell result do not want the same cap.
    #[serde(default = "default_tool_result_max_chars")]
    pub tool_result_max_chars: usize,
    /// Ceiling for the whole composed context, in estimated tokens (M7
    /// T2.1). 0 turns the budget off.
    #[serde(default = "default_prompt_budget_tokens")]
    pub prompt_budget_tokens: u32,
    /// "report" measures the drops and makes none; "enforce" applies them.
    #[serde(default = "default_budget_mode")]
    pub budget_mode: String,
    /// Show the emitter its own size against its ceiling (M7 T2.3).
    #[serde(default)]
    pub show_budget_line: bool,
    /// How many earlier sessions of the scope `recall` searches beyond this
    /// one (M7 Phase 4). 0 keeps recall inside the current conversation.
    #[serde(default = "default_recall_sessions")]
    pub recall_sessions: usize,
    /// Rolling summary cadence (M6 §5.1); 0 disables the layer.
    #[serde(default = "default_summary_every_turns")]
    pub summary_every_turns: usize,
    #[serde(default = "default_summary_rebuild_every")]
    pub summary_rebuild_every: usize,
    #[serde(default = "default_summary_max_chars")]
    pub summary_max_chars: usize,
    #[serde(default = "default_summary_input_max_chars")]
    pub summary_input_max_chars: usize,
    /// Hits per source the `recall` action returns (M6 §7).
    #[serde(default = "default_recall_top_k")]
    pub recall_top_k: usize,
    /// M9 T5.3 / M10 T3.6: nearest earlier conversations the deep tier's
    /// pre-emptive step may bring in as exemplars, as one `ToolReturned`.
    ///
    /// **0 until `--ablate` says otherwise.** That is the M9 rule for every
    /// knob whose fixture does not exist yet, and "default" is not a
    /// measurement. It also needs `[models] enabled`: without an encoder the
    /// store has no digest vectors to be near.
    #[serde(default)]
    pub exemplars_max: usize,
}

fn default_recall_top_k() -> usize {
    5
}

fn default_summary_every_turns() -> usize {
    4
}
fn default_summary_rebuild_every() -> usize {
    3
}
fn default_summary_max_chars() -> usize {
    800
}
fn default_summary_input_max_chars() -> usize {
    6000
}

fn default_remember_residual() -> String {
    "flag".into()
}
fn default_pinned_prefixes() -> Vec<String> {
    vec!["user.".into()]
}
fn default_pinned_max() -> usize {
    5
}
fn default_obligations_max() -> usize {
    5
}

fn default_guidance_max() -> usize {
    6
}

fn default_relevant_max() -> usize {
    5
}

/// Off. The prior ships inert and a measurement turns it on (M9 T3.1).
// 0.5 since M10 T5.4: the tie corpus separates at 0.5 and the verbatim arms do not move
// (plan §Results); 0 restores the pre-M9 order byte for byte.
fn default_activation_weight() -> f32 {
    0.5
}

fn default_activation_half_life_days() -> f32 {
    7.0
}
fn default_fact_stale_days() -> u64 {
    90
}

/// Eight calls. Enough that a fact has been in front of the model on more
/// than one conversation, few enough that a real freeloader shows up inside
/// a release. A guess with no corpus behind it, which is exactly why
/// `fitness_demote` is off while the dry runs collect one.
fn default_fitness_min_exposures() -> u32 {
    8
}

/// Five outcomes. A desktop turn runs to twelve iterations and most of them
/// are moves and clicks whose whole content is "it worked"; five keeps the
/// recent screen reads, which are the ones with anything in them.
fn default_trace_verbatim_lines() -> usize {
    5
}

/// The engine's own default, not a second opinion about it: a copy here
/// would drift, and the drift would show up as a budget report that
/// disagreed with the prompt it claimed to measure.
fn default_tool_result_max_chars() -> usize {
    nsengine::trace::DEFAULT_TOOL_RESULT_MAX_CHARS
}

/// Six thousand tokens of composed context. Not a model's limit — it is a
/// working ceiling for the blocks the engine controls, chosen so the pieces
/// M6 sizes (window ≈1k, facts ≈300, summary ≈250) plus a desktop turn's
/// trace sit inside it with room, and so going over is a signal rather than
/// a routine event.
fn default_prompt_budget_tokens() -> u32 {
    6000
}

/// Report, not enforce. The drops are recorded and not made until the share
/// of them that leave the next turn unaffected has been measured on real
/// sessions; Self-GC puts that at about 85% for its own prunes, and below
/// something like it the priority order is wrong rather than the idea.
fn default_budget_mode() -> String {
    "report".into()
}

/// Three earlier conversations. Recall is precision-bound, not
/// coverage-bound — irrelevant memory measurably degrades a reply
/// (findings 2026-09-02 §1) — and a lexical index over every session anyone
/// ever had would return its best match whether or not it meant anything.
fn default_recall_sessions() -> usize {
    3
}

fn default_window_turns() -> usize {
    6
}
fn default_record_max_chars() -> usize {
    300
}
fn default_line_max_chars() -> usize {
    120
}
fn default_facts_in_context() -> usize {
    10
}

impl Default for MemorySection {
    fn default() -> Self {
        Self {
            window_turns: default_window_turns(),
            record_max_chars: default_record_max_chars(),
            line_max_chars: default_line_max_chars(),
            facts_in_context: default_facts_in_context(),
            reply_grounding_check: true,
            max_echo_ratio: default_max_echo_ratio(),
            remember_residual: default_remember_residual(),
            pinned_prefixes: default_pinned_prefixes(),
            pinned_max: default_pinned_max(),
            relevant_max: default_relevant_max(),
            activation_weight: default_activation_weight(),
            summary_guidelines: Vec::new(),
            activation_half_life_days: default_activation_half_life_days(),
            obligations_max: default_obligations_max(),
            obligation_check: false,
            guidance_max: default_guidance_max(),
            archive_foreign_notes: false,
            fact_stale_days: default_fact_stale_days(),
            fitness_min_exposures: default_fitness_min_exposures(),
            fitness_demote: false,
            trace_verbatim_lines: default_trace_verbatim_lines(),
            tool_result_max_chars: default_tool_result_max_chars(),
            prompt_budget_tokens: default_prompt_budget_tokens(),
            budget_mode: default_budget_mode(),
            show_budget_line: false,
            recall_sessions: default_recall_sessions(),
            summary_every_turns: default_summary_every_turns(),
            summary_rebuild_every: default_summary_rebuild_every(),
            summary_max_chars: default_summary_max_chars(),
            summary_input_max_chars: default_summary_input_max_chars(),
            recall_top_k: default_recall_top_k(),
            exemplars_max: 0,
        }
    }
}

impl MemorySection {
    pub fn caps(&self) -> nscore::Caps {
        nscore::Caps {
            record_max_chars: self.record_max_chars,
            line_max_chars: self.line_max_chars,
        }
    }

    /// Err names the bad value; config errors are fatal at startup.
    pub fn remember_residual(&self) -> Result<nsengine::turn::RememberResidual, String> {
        match self.remember_residual.as_str() {
            "flag" => Ok(nsengine::turn::RememberResidual::Flag),
            "never" => Ok(nsengine::turn::RememberResidual::Never),
            other => Err(format!(
                "[memory] remember_residual must be \"flag\" or \"never\", got {other:?}"
            )),
        }
    }

    /// Err names the bad value. A typo here would otherwise mean the budget
    /// silently stayed in report mode, which looks exactly like a budget
    /// that found nothing to drop.
    pub fn budget_mode(&self) -> Result<nscore::BudgetMode, String> {
        nscore::BudgetMode::parse(&self.budget_mode).ok_or_else(|| {
            format!(
                "[memory] budget_mode must be \"report\" or \"enforce\", got {:?}",
                self.budget_mode
            )
        })
    }
}

/// The three model roles. Each resolves independently, so one can sit on a
/// local model while another stays in the cloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Emitter,

    Summarizer,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Emitter => "emitter",
            Role::Summarizer => "summarizer",
        }
    }
}

/// The provider the client falls back to when nothing names one.
pub const DEFAULT_BASE_URL: &str = "https://openrouter.ai/api";
pub const DEFAULT_API_KEY_ENV: &str = "OPENROUTER_API_KEY";

/// Everything one role needs to reach a provider, after the preset, the
/// `[llm]` defaults, the per-role overrides and the env overrides are
/// folded together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleTarget {
    pub role: Role,
    pub model: String,
    pub base_url: Option<String>,
    pub api_key_env: String,
    pub min_interval_ms: u64,
    pub prompt_cache: bool,
    /// Local server: any non-empty key works, so an unset key env is not a
    /// startup error.
    pub local: bool,
}

impl RoleTarget {
    /// The URL the client will actually POST to.
    pub fn base_url_or_default(&self) -> &str {
        self.base_url.as_deref().unwrap_or(DEFAULT_BASE_URL)
    }

    /// The key `lookup` gives for `api_key_env` (the caller reads the
    /// environment); a local server gets a placeholder.
    pub fn key(&self, lookup: &dyn Fn(&str) -> Option<String>) -> Option<String> {
        match lookup(&self.api_key_env).filter(|k| !k.is_empty()) {
            Some(k) => Some(k),
            None if self.local => Some("local".into()),
            None => None,
        }
    }

    /// One line for the startup banner: which model, where.
    pub fn describe(&self) -> String {
        format!(
            "{}: {} @ {}",
            self.role.as_str(),
            self.model,
            self.base_url_or_default()
        )
    }
}

/// One model role in config. Every field is optional: unset falls back to
/// `[llm]`, and for the summarizer to the emitter.
#[derive(Debug, serde::Deserialize, Default, Clone, PartialEq)]
pub struct RoleSection {
    /// `"model-id"`, or `"provider:model-id"` to point this role at a
    /// different provider than the rest.
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// M11 T0.1. How much the model may think before it answers:
    /// `"low"`, `"medium"` or `"high"`, sent as OpenRouter's
    /// `reasoning: {"effort": …}`. Unset sends no reasoning block, which is
    /// the provider's own default and the request this role has always sent.
    #[serde(default)]
    pub reasoning: Option<String>,
    /// Output-token cap for this role. Unset is the role's constant (4096 for
    /// emitter, replier and summarizer alike) — a floor chosen so a reasoning
    /// model does not spend the whole budget before the content starts.
    #[serde(default)]
    pub max_tokens: Option<u32>,
    /// `"default"` (the role's own `temperature`) or `"none"` (no sampling
    /// param at all). Claude Sonnet 5 rejects the *presence* of
    /// `temperature`, so `none` omits the key rather than changing its
    /// value; a Sonnet model id defaults this to `none` on its own.
    #[serde(default)]
    pub sampling: Option<String>,
    /// `thinking = false` sends `reasoning: {"enabled": false}`, for models
    /// that reason by default where this role wants a tool call, not a
    /// monologue. Unset sends nothing.
    #[serde(default)]
    pub thinking: Option<bool>,
}

/// An absent `[llm]` table must mean exactly what an empty one means. Every
/// field here is a plain `#[serde(default)]`, so the derived `Default` is that
/// meaning; a field given `#[serde(default = "...")]` would make the two
/// disagree, and `an_absent_llm_table_is_an_empty_one` fails when they do.
#[derive(Debug, serde::Deserialize, Clone, Default, PartialEq)]
pub struct LlmConfig {
    /// Named preset — `ns-app providers` lists them. Supplies base_url,
    /// api_key_env, a default model, the provider's rate limit and whether
    /// prompt-cache breakpoints survive the hop. One word swaps the agent.
    #[serde(default)]
    pub provider: Option<String>,
    /// Spelled-out endpoint; overrides the preset's base_url.
    #[serde(default)]
    pub base_url: Option<String>,
    /// Name of the environment variable holding the provider API key.
    /// The key itself never lives in config.
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// Minimum spacing between requests to one provider, shared by every
    /// role. Unset: the provider's own value (0 for most).
    #[serde(default)]
    pub min_interval_ms: Option<u64>,
    /// Send Anthropic cache breakpoints. Unset: the provider's own value.
    #[serde(default)]
    pub prompt_cache: Option<bool>,
    /// M10 P4 (decision 2b): give the *emitter* a breakpoint too, after its
    /// window block. Default **false**, and false is the request the emitter
    /// has always sent, byte for byte.
    ///
    /// Separate from `prompt_cache` because the two are gated on different
    /// facts. `prompt_cache` says whether breakpoints survive the hop to the
    /// provider — a property of the endpoint. This says whether an emitter
    /// prefix is worth one, which needs the tool array to be stable inside a
    /// turn (M10 P2's rule) and the prefix to clear the provider's
    /// 1,024-token floor. It has no effect unless `prompt_cache` is on.
    #[serde(default)]
    pub prompt_cache_emitter: bool,
    /// M10 T1.3: `"full"` (the default) or `"slim"` — which spelling of
    /// every tool description rides on each emitter call. `slim` is the
    /// same tool set with shorter text; it never removes a parameter.
    /// Default stays `full` until the live Malformed/IllegalAction rates of
    /// M10 T1.6 say `slim` holds.
    #[serde(default)]
    pub schema_profile: Option<String>,
    /// M13 T3.1: let one call run the action *and* speak the line it came
    /// with, instead of that text becoming rationale and the turn buying a
    /// second call to say what it just did. Default **false**, and inert
    /// inert unless the model is offered the answer at all, which it always
    /// is.
    ///
    /// Acting and answering were alternatives, which left the commonest task
    /// turn there is — do this, and tell me you did — costing two requests to
    /// express. The limit is that the text is written before the action runs,
    /// so it can say what is being done and never what came back; the closing
    /// instruction says so in as many words.
    #[serde(default)]
    pub act_and_answer: bool,
    /// The model that chooses the actions and writes the reply.
    #[serde(default)]
    pub emitter: RoleSection,
    /// The rolling-summary model (M6 §5.1). Falls back to the emitter's
    /// model and provider; any field can point it elsewhere.
    #[serde(default)]
    pub summarizer: RoleSection,
}

fn unknown_provider(name: &str, where_: &str) -> String {
    format!(
        "{where_} provider {name:?} is unknown — known providers: {}",
        nsllm::provider::names().join(", ")
    )
}

fn is_loopback(url: &str) -> bool {
    ["localhost", "127.0.0.1", "0.0.0.0", "[::1]"]
        .iter()
        .any(|h| url.contains(h))
}

impl LlmConfig {
    /// `[llm] schema_profile`, resolved. Err carries the message a startup
    /// error should print; unset is [`nscore::SchemaProfile::Full`].
    pub fn schema_profile(&self) -> Result<nscore::SchemaProfile, String> {
        match self.schema_profile.as_deref() {
            None => Ok(nscore::SchemaProfile::Full),
            Some(s) => nscore::SchemaProfile::parse(s).map_err(|e| format!("[llm] {e}")),
        }
    }

    fn section(&self, role: Role) -> &RoleSection {
        match role {
            Role::Emitter => &self.emitter,
            Role::Summarizer => &self.summarizer,
        }
    }

    /// Env overrides, applied after parsing so `parse` stays pure:
    /// `NS_PROVIDER` repoints every role, `NS_MODEL` sets every role's model.
    ///
    /// Switching backends drops the model ids and endpoints belonging to the
    /// old one: `NS_PROVIDER=ollama` must not go on asking for
    /// "google/gemini-3.8-flash". Naming the provider the config already
    /// resolves to changes nothing, and an explicit `NS_MODEL` always wins.
    pub fn apply_overrides(&mut self, provider: Option<String>, model: Option<String>) {
        if let Some(name) = provider {
            let target = nsllm::provider::find(&name);
            let current = self
                .role(Role::Emitter)
                .ok()
                .and_then(|t| nsllm::provider::for_base_url(t.base_url_or_default()));
            // Only a preset with a default model can replace what it clears.
            let switching = match (target, current) {
                (Some(t), Some(c)) => t.name != c.name,
                (Some(_), None) => true,
                (None, _) => false,
            } && target.is_some_and(|t| t.default_model.is_some());
            self.provider = Some(name);
            if switching {
                self.base_url = None;
                self.api_key_env = None;
                for s in [&mut self.emitter, &mut self.summarizer] {
                    s.model = None;
                    s.base_url = None;
                    s.api_key_env = None;
                    // M11 T0.1: a shape is chosen for a model — an effort
                    // level or a sampling opt-out belongs to the backend
                    // being left behind, exactly as its model id does.
                    s.reasoning = None;
                    s.max_tokens = None;
                    s.sampling = None;
                    s.thinking = None;
                }
            }
        }
        if let Some(m) = model {
            for s in [&mut self.emitter, &mut self.summarizer] {
                s.model = Some(m.clone());
            }
        }
    }

    /// The `[llm] provider` preset, if one is named. Err on an unknown name:
    /// silently falling back to OpenRouter would hide a typo behind a bill.
    pub fn preset(&self) -> Result<Option<&'static nsllm::provider::Provider>, String> {
        match self.provider.as_deref() {
            None => Ok(None),
            Some(name) => nsllm::provider::find(name)
                .map(Some)
                .ok_or_else(|| unknown_provider(name, "[llm]")),
        }
    }

    /// Resolve one role. Precedence, most specific first: the role's own
    /// fields, the provider named in its `provider:model` prefix, the
    /// `[llm]` literals, the `[llm] provider` preset.
    pub fn role(&self, role: Role) -> Result<RoleTarget, String> {
        let global = self.preset()?;
        let section = self.section(role);
        // The summarizer inherits the emitter's spec — prefix included.
        let spec = section.model.clone().or_else(|| {
            (role == Role::Summarizer)
                .then(|| self.emitter.model.clone())
                .flatten()
        });
        let (prefix, model) = match spec.as_deref() {
            Some(s) => {
                let (p, m) = nsllm::provider::split_model(s);
                (p, m.to_string())
            }
            None => (None, String::new()),
        };

        let base_url = section
            .base_url
            .clone()
            .or_else(|| prefix.map(|p| p.base_url.to_string()))
            .or_else(|| self.base_url.clone())
            .or_else(|| global.map(|p| p.base_url.to_string()));
        let api_key_env = section
            .api_key_env
            .clone()
            .or_else(|| prefix.map(|p| p.api_key_env.to_string()))
            .or_else(|| self.api_key_env.clone())
            .or_else(|| global.map(|p| p.api_key_env.to_string()))
            .unwrap_or_else(|| DEFAULT_API_KEY_ENV.to_string());

        // Rate limit, prompt cache and key-optionality follow the URL that
        // is actually used, so a config that spells the endpoint out gets
        // the same treatment as one that names the preset.
        let url = base_url.as_deref().unwrap_or(DEFAULT_BASE_URL);
        let effective = nsllm::provider::for_base_url(url);
        let min_interval_ms = self
            .min_interval_ms
            .or(effective.map(|p| p.min_interval_ms))
            .unwrap_or(0);
        let prompt_cache = self
            .prompt_cache
            .or(effective.map(|p| p.prompt_cache))
            .unwrap_or(false);
        let local = effective
            .map(|p| p.local)
            .unwrap_or_else(|| is_loopback(url));

        let model = if model.is_empty() {
            let named = prefix.or(global).or(effective);
            named
                .and_then(|p| p.default_model)
                .map(str::to_string)
                .ok_or_else(|| match named {
                    Some(p) => format!(
                        "[llm.{}] model is not set and provider {:?} has no default — \
                         set model = \"…\"",
                        role.as_str(),
                        p.name
                    ),
                    None => format!(
                        "[llm.{}] model is not set and base_url {url:?} matches no preset — \
                         set model = \"…\", or name a preset: [llm] provider = \"…\"",
                        role.as_str()
                    ),
                })?
        } else {
            model
        };

        Ok(RoleTarget {
            role,
            model,
            base_url,
            api_key_env,
            min_interval_ms,
            prompt_cache,
            local,
        })
    }

    /// One role's four shaping fields, parsed (M11 T0.1). Err carries the
    /// message a startup error prints, naming the section and the bad value
    /// the way `schema_profile` and `budget_mode` do — a typo here would
    /// otherwise look exactly like a model that ignores the knob.
    pub fn shaping(&self, role: Role) -> Result<nsllm::provider::RoleShaping, String> {
        let s = self.section(role);
        let where_ = role.as_str();
        let sampling = match &s.sampling {
            None => None,
            Some(v) => Some(
                nsllm::provider::Sampling::parse(v).map_err(|e| format!("[llm.{where_}] {e}"))?,
            ),
        };
        let reasoning = match &s.reasoning {
            None => None,
            Some(v) => {
                Some(nsllm::provider::parse_effort(v).map_err(|e| format!("[llm.{where_}] {e}"))?)
            }
        };
        Ok(nsllm::provider::RoleShaping {
            reasoning,
            max_tokens: s.max_tokens,
            sampling,
            thinking: s.thinking,
        })
    }

    /// The request shape one role sends: its own default folded through the
    /// config and the Sonnet safety net (M11 T0.2/T0.3). The second half of
    /// the pair is the startup line to print when the net fired.
    ///
    /// One function so `main.rs` cannot resolve a role's model down one path
    /// and its shape down another.
    pub fn shape(
        &self,
        role: Role,
        model: &str,
        base: nsllm::provider::RequestShape,
    ) -> Result<(nsllm::provider::RequestShape, Option<String>), String> {
        Ok(self.shaping(role)?.resolve(role.as_str(), model, base))
    }

    /// Emitter, replier, summarizer — the order the banner prints them in.
    pub fn roles(&self) -> Result<Vec<RoleTarget>, String> {
        [Role::Emitter, Role::Summarizer]
            .into_iter()
            .map(|r| self.role(r))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct EngineSection {
    pub max_iterations: u32,
    pub max_emit_retries: u32,
    /// Whether an irreversible action is staged and confirmed before it runs.
    ///
    /// True for a session someone is sitting in front of. False for one meant
    /// to run unattended: there is nobody to answer the prompt, so the gate
    /// stops being a safeguard and becomes a stall. Turning it off means every
    /// irreversible action the model proposes happens — clicks and typing on a
    /// real desktop included, where there is no undo for "sent the email".
    /// The brakes that remain are the machine's own: the local override, the
    /// arming chord, and the badge's pie menu.
    #[serde(default = "default_confirm_irreversible")]
    pub confirm_irreversible: bool,
    /// How many turns may run at once across all sessions (multi-conversation
    /// plan Phase 2). Each session is still one turn at a time; this bounds
    /// how many sessions are mid-turn. `1` is the CLI's serial behaviour. A
    /// larger number overlaps the waiting of several conversations — it does
    /// not add requests: the per-provider throttle and the daily allowance
    /// stay global. Read through `worker_slots()`, which refuses 0.
    #[serde(default = "default_worker_slots")]
    pub worker_slots: usize,
    /// The same, for `ns-app serve`, and the reason it is a second key: the
    /// terminal is one person typing, so `worker_slots = 1` is right there
    /// and inherited here it is a latency bug — the second client to speak
    /// waits out the first client's model calls, which are seconds.
    ///
    /// What a slot overlaps is *waiting*, not requests: pacing hangs off the
    /// credential (one throttle per endpoint and key) and the daily
    /// allowance stays global, so the extra slots buy latency and cost
    /// nothing. Read through `slots_for(true)`, which refuses 0.
    #[serde(default = "default_serve_worker_slots")]
    pub serve_worker_slots: usize,
    /// The ceiling on turns running at once across *every* bot in the
    /// process, handed to `ShardSlots`. Twenty bots at four slots each
    /// is eighty concurrent turns on one box, which is a memory and file
    /// handle number rather than a latency one — so the shard keeps its own
    /// bound below the sum. Read from `config.toml` alone: a `[[bots]]`
    /// entry cannot set it.
    #[serde(default = "default_shard_worker_slots")]
    pub shard_worker_slots: usize,
}

fn default_confirm_irreversible() -> bool {
    true
}

fn default_worker_slots() -> usize {
    1
}

fn default_serve_worker_slots() -> usize {
    4
}

fn default_shard_worker_slots() -> usize {
    16
}

impl Default for EngineSection {
    fn default() -> Self {
        Self {
            max_iterations: 5,
            max_emit_retries: 3,
            confirm_irreversible: default_confirm_irreversible(),
            worker_slots: default_worker_slots(),
            serve_worker_slots: default_serve_worker_slots(),
            shard_worker_slots: default_shard_worker_slots(),
        }
    }
}

impl EngineSection {
    /// Err names the bad value; config errors are fatal at startup. Zero
    /// slots would park every turn forever.
    pub fn worker_slots(&self) -> Result<usize, String> {
        match self.worker_slots {
            0 => Err("[engine] worker_slots must be at least 1, got 0".into()),
            n => Ok(n),
        }
    }

    /// How many turns one bot runs at once, for the mode being built:
    /// `serve_worker_slots` when serving, `worker_slots` in the terminal
    /// (plan B6). Which key the error names is which key was read.
    pub fn slots_for(&self, serve: bool) -> Result<usize, String> {
        if !serve {
            return self.worker_slots();
        }
        match self.serve_worker_slots {
            0 => Err("[engine] serve_worker_slots must be at least 1, got 0".into()),
            n => Ok(n),
        }
    }

    /// The process's ceiling across every bot. `ShardSlots` floors a 0 at
    /// 1 rather than parking every turn forever; refusing it here means an
    /// operator who typed one is told, instead of running one turn at a time
    /// across the whole shard and wondering why.
    pub fn shard_worker_slots(&self) -> Result<usize, String> {
        match self.shard_worker_slots {
            0 => Err("[engine] shard_worker_slots must be at least 1, got 0".into()),
            n => Ok(n),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize, Default)]
pub struct PersonaSection {
    #[serde(default)]
    pub text: String,
}

/// [library] — what this bot uses out of the shared library, by name.
///
/// Files, referenced rather than copied. Copying the text into each bot
/// would let two bots meant to share a persona drift apart silently,
/// which is the thing "shared" exists to prevent; a database would give up
/// the property that makes the config reviewable, which is that it is
/// files you can read and diff.
///
/// The names are spelled here rather than at the top level because
/// `[persona]` is already a table: `persona = "support-brief"` beside
/// `[persona] text = "…"` is a config that cannot be parsed at all.
#[derive(Debug, Clone, PartialEq, Default, serde::Deserialize)]
pub struct LibrarySection {
    /// `personas/<name>.md`. Ignored, and reported as overridden, when this
    /// bot writes its own `[persona] text`.
    #[serde(default)]
    pub persona: Option<String>,
    /// `modules/<name>.toml`, each a file of `[[http_component]]` entries.
    /// These *add* to whatever the bot defines inline: "this bot
    /// also has X" is the normal case, and "this bot has none of the
    /// shared ones" is not.
    #[serde(default)]
    pub modules: Vec<String>,
    /// `flows/<name>/`, the highest version. Narrows which tools the emitter is offered and names the
    /// details still to collect (docs/flows-spec.md). One per bot.
    #[serde(default)]
    pub flow: Option<String>,
    /// One of the bot's own flows, where the conversation sits when no other flow is on (flow
    /// handoffs plan, H-D8). Empty: the general bot. Read by the Flows tab's test chat only: `ns-app`
    /// runs at most one flow, so there is nothing to rest between (H-D7).
    #[serde(default)]
    pub rest_flow: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct StoreSection {
    pub path: String,
}

impl Default for StoreSection {
    fn default() -> Self {
        Self {
            path: "ns.sqlite".into(),
        }
    }
}

/// [evolution] — the self-improvement pass (spec 2026-09-02).
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct EvolutionSection {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_learned_path")]
    pub learned_path: String,
    #[serde(default = "default_ledger_path")]
    pub ledger_path: String,
    /// 0 = batch (`ns-app evolve`) only.
    #[serde(default = "default_idle_after_secs")]
    pub idle_after_secs: u64,
    #[serde(default)]
    pub regression_budget: u32,
    #[serde(default = "default_probe_budget")]
    pub probe_budget_turns: u32,
    #[serde(default = "default_max_notes")]
    pub max_notes: usize,
    #[serde(default = "default_replay_cap")]
    pub regression_replay_cap: usize,
    /// M8 T2.1. Jaccard over content tokens at or above which two user turns
    /// are the same question in different words. A key rather than a
    /// constant because the number is a guess with no corpus behind it yet
    /// (`2026-09-09-symbolic-evaluation-findings.md` §1) — the exact-repeat
    /// band, which is what T2.7 will calibrate against, does not depend on it.
    #[serde(default = "default_reask_jaccard")]
    pub reask_jaccard: f32,
    /// M8 T3.1: rows the embeddings backfill may embed per `/embed` call,
    /// and how many calls one pass may make.
    ///
    /// Under `[evolution]` and not `[recall]` because this is a property of
    /// the *pass* — how much of the idle window the backfill may take before
    /// grading and consolidation need it. It is resumable, so a cap that
    /// stops early costs a later pass rather than a re-run, and it never
    /// runs in a turn.
    #[serde(default = "default_embed_backfill_batch")]
    pub embed_backfill_batch: usize,
    #[serde(default = "default_embed_backfill_batches")]
    pub embed_backfill_batches: usize,
    /// S3: the start of the session ids this bot's pass learns from
    /// (`"sales/"`). Never read from the file: `bots::load_bots` sets it for every bot, one
    /// alone included (S4: every session id starts with its bot). `None` mines every session.
    #[serde(skip)]
    pub session_prefix: Option<String>,
    /// Whether this bot's pass also runs the store-wide steps (fact fitness, consolidation,
    /// digests, the embeddings backfill). Never read from the file: `bots::load_bots` keeps it
    /// on for the first bot only, so the work runs once per store.
    #[serde(skip_deserializing, default = "default_true")]
    pub store_wide: bool,
}

/// 0.6: a reply more than half of which is one lifted run is a copy, not
/// an answer. Below that, shared phrasing is ordinary language.
fn default_max_echo_ratio() -> f32 {
    0.6
}

fn default_true() -> bool {
    true
}
fn default_learned_path() -> String {
    "learned.toml".into()
}
fn default_ledger_path() -> String {
    "evolution-ledger.json".into()
}
fn default_idle_after_secs() -> u64 {
    300
}
fn default_probe_budget() -> u32 {
    40
}
fn default_max_notes() -> usize {
    20
}
fn default_replay_cap() -> usize {
    200
}
fn default_reask_jaccard() -> f32 {
    0.6
}

impl Default for EvolutionSection {
    fn default() -> Self {
        Self {
            enabled: true,
            learned_path: default_learned_path(),
            ledger_path: default_ledger_path(),
            idle_after_secs: default_idle_after_secs(),
            regression_budget: 0,
            probe_budget_turns: default_probe_budget(),
            max_notes: default_max_notes(),
            regression_replay_cap: default_replay_cap(),
            reask_jaccard: default_reask_jaccard(),
            embed_backfill_batch: default_embed_backfill_batch(),
            embed_backfill_batches: default_embed_backfill_batches(),
            session_prefix: None,
            store_wide: true,
        }
    }
}

impl EvolutionSection {
    /// `memory` rather than a loose `fact_stale_days`: M9 T4.4 needs the
    /// pinned prefixes and the two fitness knobs as well, and three more
    /// positional `u64`s at this call site would be three more chances to
    /// pass them in the wrong order.
    pub fn pass_config(
        &self,
        dry_run: bool,
        memory: &MemorySection,
        models: &ModelsSection,
    ) -> nsevolution::pass::PassConfig {
        let fact_stale_days = memory.fact_stale_days;
        nsevolution::pass::PassConfig {
            regression_budget: self.regression_budget,
            probe_budget_turns: self.probe_budget_turns,
            max_notes: self.max_notes,
            regression_replay_cap: self.regression_replay_cap,
            dry_run,
            // M12 T0.2: `--spend` is a flag of the run, not a config knob —
            // `build_pass` sets it from the command line.
            spend: false,
            fact_stale_days,
            // The CLI maps every session to one scope (M6 §15), so digests
            // are written under it. Serve reads digests under each turn's fact
            // scope, so it finds none of these.
            // shortcut: serve has no cross-session digest recall; upgrade by
            // passing a scope mapping to `write_session_digests` (ns-evolution).
            digest_scope: "global".into(),
            evaluate: nsevolution::evaluate::EvaluateConfig {
                reask_jaccard: self.reask_jaccard,
                budget_turns: models.evaluate_budget_turns,
                ..Default::default()
            },
            // The symbolic checks are the baseline every other evaluator is
            // calibrated against (T2.7), so they are what the gate believes
            // until a κ threshold says otherwise.
            authoritative_evaluator: "symbolic".into(),
            evaluator_min_kappa: models.evaluator_min_kappa,
            fitness_min_exposures: memory.fitness_min_exposures,
            fitness_demote: memory.fitness_demote,
            pinned_prefixes: memory.pinned_prefixes.clone(),
            embed_backfill_batch: self.embed_backfill_batch,
            embed_backfill_batches: self.embed_backfill_batches,
            // `build_pass` sets the bot's flow and `[chat]` labels, which live outside
            // `[evolution]`.
            flow: None,
            labels: nscore::chat::Labels::default(),
            // S3: which bot's sessions this pass learns from, and whether it is the one that
            // runs the store-wide steps; both set by `bots::load_bots`.
            session_prefix: self.session_prefix.clone(),
            store_wide: self.store_wide,
        }
    }
    /// Driver B interval; None when disabled or set to 0.
    pub fn idle_after(&self) -> Option<std::time::Duration> {
        (self.enabled && self.idle_after_secs > 0)
            .then(|| std::time::Duration::from_secs(self.idle_after_secs))
    }
}

impl AppConfig {
    /// config.toml's `[llm]`: the account every bot shares, whatever model a bot names for
    /// itself (S5b). The store's hosted encoder and the judge read this, never `llm`.
    pub fn shared_llm(&self) -> &LlmConfig {
        self.shared_llm.as_ref().unwrap_or(&self.llm)
    }

    /// `NS_PROVIDER` / `NS_MODEL` over both `llm` and the shared `[llm]` kept beside it, so the
    /// override reaches every bot and what they share alike.
    pub fn apply_llm_overrides(&mut self, provider: Option<String>, model: Option<String>) {
        if let Some(shared) = &mut self.shared_llm {
            shared.apply_overrides(provider.clone(), model.clone());
        }
        self.llm.apply_overrides(provider, model);
    }

    pub fn parse(toml_text: &str) -> Result<AppConfig, String> {
        let parsed: AppConfig = toml::from_str(toml_text).map_err(|e| e.to_string())?;
        parsed.refuse_retired_keys(toml_text)?;
        Ok(parsed)
    }

    /// What startup resolves out of a config that has already parsed, short
    /// of anything the environment decides (keys, tokens): a file that parses
    /// and fails this still does not start. An unknown provider is the
    /// commonest case, and it is a string, so it parses.
    pub fn resolves(&self) -> Result<(), String> {
        self.llm.schema_profile()?;
        self.router.depth()?;
        self.memory.budget_mode()?;
        self.recall.encoder()?;
        for target in self.llm.roles()? {
            self.llm.shaping(target.role)?;
        }
        Ok(())
    }

    /// Keys that used to mean something and no longer do.
    ///
    /// Nothing here denies unknown fields, so a key that is removed from the
    /// struct becomes a line that parses and is ignored — a deployment that
    /// pinned its reply model to a cheap one would go on paying for the
    /// expensive one with the file still saying otherwise. A refusal naming
    /// the key is the only version of this that a reader can act on.
    fn refuse_retired_keys(&self, toml_text: &str) -> Result<(), String> {
        let table: toml::Value = toml::from_str(toml_text).map_err(|e| e.to_string())?;
        let retired = [
            (
                "llm.replier",
                "the model that wrote the reply is the model that chooses the actions \
                 (2026-09-14); set [llm.emitter] instead",
            ),
            (
                "llm.capability",
                "every deployment is the `strong` one now; the knob it selected is gone",
            ),
            (
                "llm.chat_act_or_answer",
                "the offer to answer is unconditional; there is no second model to \
                 decline it in favour of",
            ),
            ("llm.act_or_answer_every_tier", "every tier is offered it"),
        ];
        for (path, why) in retired {
            let mut here = Some(&table);
            for segment in path.split('.') {
                here = here.and_then(|t| t.get(segment));
            }
            if here.is_some() {
                return Err(format!("[{path}] is no longer read: {why}"));
            }
        }
        Ok(())
    }

    /// The agent to drive, if any. `NS_POINTER_ADDR` — the same variable
    /// `ns-pointer-mcp` and the CLI read — repoints a configured section or
    /// stands in for a missing one, so one export tries a different machine
    /// without editing the file.
    pub fn pointer_target(&self, env_addr: Option<String>) -> Option<PointerSection> {
        match (&self.pointer, env_addr) {
            (Some(p), Some(addr)) => Some(PointerSection {
                addr,
                token_env: p.token_env.clone(),
                messages: p.messages,
                // Deliberately not carried over: the override names a port on
                // the machine that was configured, and the env var has just
                // pointed everything at a different one.
                messages_addr: None,
            }),
            (Some(p), None) => Some(p.clone()),
            (None, Some(addr)) => Some(PointerSection {
                addr,
                token_env: default_pointer_token_env(),
                messages: true,
                messages_addr: None,
            }),
            (None, None) => None,
        }
    }

    /// DS-7: the one line startup prints when this bot has a catalogue
    /// and the router is on. A warning, not a refusal: the router has its
    /// own plan (`2026-11-26-classifier-router.md`), and until it lands the
    /// operator chooses between the router and search on every turn.
    pub fn datastore_router_note(&self) -> Option<&'static str> {
        (self.datastore.is_some() && self.router.enabled).then_some(DATASTORE_ROUTER_NOTE)
    }
}

// Tests read the environment directly; clippy has no in-tests switch for disallowed_methods.
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    /// One-process plan A0: `LlmConfig::default()` is derived, so this pins it
    /// to what serde makes of an empty `[llm]` and of no `[llm]` at all.
    #[test]
    fn an_absent_llm_table_is_an_empty_one() {
        let empty: LlmConfig = toml::from_str("").expect("an empty table");
        assert_eq!(LlmConfig::default(), empty);
        #[derive(serde::Deserialize)]
        struct Holder {
            #[serde(default)]
            llm: LlmConfig,
        }
        let absent: Holder = toml::from_str("").expect("no table");
        let present: Holder = toml::from_str("[llm]\n").expect("an empty table");
        assert_eq!(absent.llm, empty);
        assert_eq!(present.llm, empty);
    }

    /// WhatsApp plan W0c: the salt is gone, and a file written before still
    /// loads with its `session_salt_env` ignored.
    #[test]
    fn an_old_config_with_a_salt_key_still_loads() {
        let cfg = AppConfig::parse(
            "[llm]\nprovider = \"ollama\"\n[whatsapp]\nphone_number_id = \"1\"\n\
             access_token_env = \"T\"\napp_secret_env = \"S\"\nsession_salt_env = \"L\"\n",
        )
        .expect("a file from before loads");
        let whatsapp = cfg.whatsapp.expect("the section");
        assert_eq!(
            (
                whatsapp.access_token_env.as_str(),
                whatsapp.app_secret_env.as_str()
            ),
            ("T", "S")
        );
    }

    #[test]
    fn full_config_parses() {
        let cfg = AppConfig::parse(
            r#"
            [llm]
            base_url = "http://localhost:9999"
            [llm.emitter]
            model = "anthropic/claude-haiku-4.5"
            [llm.summarizer]
            model = "anthropic/claude-sonnet-5"
            [engine]
            max_iterations = 4
            max_emit_retries = 2
            [persona]
            text = "You are Tomáš."
            [store]
            path = "/tmp/ns.sqlite"
            [[http_component]]
            name = "check_stock"
            description = "Check stock"
            url = "https://example.test/stock"
            side_effect = "Pure"
            args_schema = { type = "object", properties = { product = { type = "string" } }, required = ["product"] }
            "#,
        )
        .unwrap();
        assert_eq!(cfg.llm.base_url.as_deref(), Some("http://localhost:9999"));
        let emitter = cfg.llm.role(Role::Emitter).unwrap();
        assert_eq!(emitter.model, "anthropic/claude-haiku-4.5");
        assert_eq!(emitter.base_url.as_deref(), Some("http://localhost:9999"));
        assert_eq!(cfg.engine.max_iterations, 4);
        assert_eq!(cfg.persona.text, "You are Tomáš.");
        assert_eq!(cfg.http_components.len(), 1);
        assert_eq!(cfg.http_components[0].name, "check_stock");
    }

    /// M10 T2.3 and P4. Both knobs default to today's behaviour, and an
    /// unknown depth is a startup error rather than a silent `full` — a
    /// deployment that asked for `adaptive` and got `full` would read its
    /// own escalation rate as a success.
    #[test]
    fn depth_and_the_emitter_cache_knob_default_to_todays_behaviour() {
        let plain = AppConfig::parse("").unwrap();
        assert_eq!(plain.router.depth().unwrap(), nscore::Depth::Full);
        assert_eq!(plain.router.router().depth, nscore::Depth::Full);
        assert!(!plain.llm.prompt_cache_emitter);

        let on = AppConfig::parse(
            "[router]\ndepth = \"adaptive\"\n[llm]\nprompt_cache_emitter = true\n",
        )
        .unwrap();
        assert_eq!(on.router.depth().unwrap(), nscore::Depth::Adaptive);
        assert_eq!(on.router.router().depth, nscore::Depth::Adaptive);
        assert!(on.llm.prompt_cache_emitter);
        // The cue lists are untouched by the depth knob.
        assert!(!on.router.router().task_cues.is_empty());

        let err = AppConfig::parse("[router]\ndepth = \"shallow\"")
            .unwrap()
            .router
            .depth()
            .unwrap_err();
        assert!(err.starts_with("[router] "), "{err}");
        assert!(err.contains("full, adaptive"), "{err}");
    }

    /// Chat-elements plan, C-D4 and C-D10: no `[chat]` means elements off and English labels; a
    /// bot's own labels are read, the ones it leaves out stay English, and a label over 20
    /// characters (or an empty one) stops the config at load, naming the label.
    #[test]
    fn chat_elements_default_off_and_labels_are_checked_at_load() {
        let plain = AppConfig::parse("").unwrap();
        assert!(!plain.chat.elements);
        assert_eq!(plain.chat.labels, nscore::chat::Labels::default());

        let czech = AppConfig::parse(
            "[chat]\nelements = true\n[chat.labels]\ncontinue = \"Pokračovat\"\nnot_now = \"Teď ne\"\n",
        )
        .unwrap();
        assert!(czech.chat.elements);
        assert_eq!(czech.chat.labels.resume, "Pokračovat");
        assert_eq!(czech.chat.labels.not_now, "Teď ne");
        assert_eq!(czech.chat.labels.confirm, "Confirm");

        let long =
            AppConfig::parse("[chat.labels]\ncancel = \"Cancel this whole thing\"\n").unwrap_err();
        assert!(long.contains("[chat.labels] cancel"), "{long}");
        let empty = AppConfig::parse("[chat.labels]\nchoose = \" \"\n").unwrap_err();
        assert!(empty.contains("[chat.labels] choose"), "{empty}");
        // Twenty characters exactly is allowed.
        assert!(AppConfig::parse("[chat.labels]\nconfirm = \"Potvrdit objednávku!\"\n").is_ok());
    }

    /// M12 T3.2. Off is today's behaviour: every note reaches the prompt,
    /// whichever emitter it was learned on. A deployment that switched
    /// emitters turns it on to stop inheriting the old model's notes.
    #[test]
    fn archive_foreign_notes_defaults_to_off_and_round_trips() {
        assert!(!AppConfig::parse("").unwrap().memory.archive_foreign_notes);
        let on = AppConfig::parse("[memory]\narchive_foreign_notes = true\n").unwrap();
        assert!(on.memory.archive_foreign_notes);
        // The rest of [memory] is untouched by the knob.
        assert_eq!(
            on.memory.window_turns,
            MemorySection::default().window_turns
        );
    }

    /// M10 T1.3. The knob defaults to today's behaviour, the way every knob
    /// in this plan does, and an unknown spelling is a startup error rather
    /// than a silent fall back to `full` — a deployment that asked for `slim`
    /// and got `full` would read its own token numbers wrong.
    #[test]
    fn schema_profile_defaults_to_full_and_rejects_an_unknown_name() {
        assert_eq!(
            AppConfig::parse("").unwrap().llm.schema_profile().unwrap(),
            nscore::SchemaProfile::Full
        );
        assert_eq!(
            AppConfig::parse("[llm]\nschema_profile = \"slim\"")
                .unwrap()
                .llm
                .schema_profile()
                .unwrap(),
            nscore::SchemaProfile::Slim
        );
        let err = AppConfig::parse("[llm]\nschema_profile = \"tiny\"")
            .unwrap()
            .llm
            .schema_profile()
            .unwrap_err();
        assert!(err.contains("tiny") && err.contains("full, slim"), "{err}");
    }

    #[test]
    fn api_key_env_defaults_to_openrouter_and_is_configurable() {
        let d = AppConfig::parse("").unwrap();
        assert_eq!(
            d.llm.role(Role::Emitter).unwrap().api_key_env,
            "OPENROUTER_API_KEY"
        );
        let m = AppConfig::parse("[llm]\napi_key_env = \"MISTRAL_API_KEY\"").unwrap();
        assert_eq!(
            m.llm.role(Role::Emitter).unwrap().api_key_env,
            "MISTRAL_API_KEY"
        );
    }

    /// A config that spells the endpoint out instead of naming the preset
    /// still gets that provider's rate limit and prompt-cache behaviour.
    /// M8 T3.5 / M10 P3: `[recall]` parses, and every default is today's
    /// behaviour — hybrid off, exemplars off, coarse 10, 800 ms.
    #[test]
    fn the_recall_section_defaults_to_todays_behaviour_and_parses() {
        let bare = AppConfig::parse("").unwrap();
        assert!(!bare.recall.hybrid);
        assert_eq!(bare.recall.coarse_k, 10);
        assert_eq!(bare.recall.rerank_budget_ms, 800);
        assert_eq!(bare.recall.embed_model, "bge-m3");
        assert_eq!(bare.memory.exemplars_max, 0);
        assert_eq!(bare.evolution.embed_backfill_batch, 64);

        let set = AppConfig::parse(
            "[recall]\n\
             hybrid = true\n\
             coarse_k = 20\n\
             rerank_budget_ms = 1500\n\
             [memory]\n\
             exemplars_max = 2\n\
             [evolution]\n\
             embed_backfill_batch = 8\n",
        )
        .unwrap();
        assert!(set.recall.hybrid);
        assert_eq!(set.recall.coarse_k, 20);
        assert_eq!(set.recall.rerank_budget_ms, 1500);
        assert_eq!(set.memory.exemplars_max, 2);
        let pc = set.evolution.pass_config(true, &set.memory, &set.models);
        assert_eq!(pc.embed_backfill_batch, 8);
    }

    /// `[recall] encoder`: the default is the local service, as before the
    /// key existed, and `"remote"` does not resolve until both of its model
    /// ids are the provider's.
    #[test]
    fn the_recall_encoder_defaults_to_local_and_remote_needs_both_model_ids() {
        let bare = AppConfig::parse("").unwrap();
        assert_eq!(bare.recall.encoder, "local");
        assert_eq!(bare.recall.rerank_model, None);
        assert_eq!(bare.recall.encoder(), Ok(RecallEncoder::Local));
        assert!(bare.resolves().is_ok());

        let remote = AppConfig::parse(
            "[recall]\n\
             encoder = \"remote\"\n\
             embed_model = \"baai/bge-m3\"\n\
             rerank_model = \"mongodb/rerank-2.5-lite\"\n",
        )
        .unwrap();
        assert_eq!(
            remote.recall.encoder(),
            Ok(RecallEncoder::Remote {
                embed_model: "baai/bge-m3".into(),
                rerank_model: "mongodb/rerank-2.5-lite".into(),
            })
        );
        assert!(remote.resolves().is_ok());

        // No reranker named: nsmodels serves the one it was started with, a
        // provider has to be told.
        let no_reranker =
            AppConfig::parse("[recall]\nencoder = \"remote\"\nembed_model = \"baai/bge-m3\"\n")
                .unwrap();
        let err = no_reranker.recall.encoder().unwrap_err();
        assert!(err.contains("rerank_model"), "{err}");
        assert!(no_reranker.resolves().is_err());

        // The default embedder name is nsmodels' own, which no provider knows.
        let local_name = AppConfig::parse(
            "[recall]\nencoder = \"remote\"\nrerank_model = \"mongodb/rerank-2.5-lite\"\n",
        )
        .unwrap();
        let err = local_name.recall.encoder().unwrap_err();
        assert!(
            err.contains("embed_model") && err.contains("bge-m3"),
            "{err}"
        );

        let typo = AppConfig::parse("[recall]\nencoder = \"cloud\"\n").unwrap();
        let err = typo.resolves().unwrap_err();
        assert!(err.contains("\"cloud\""), "{err}");
    }

    #[test]
    fn min_interval_and_prompt_cache_follow_the_resolved_base_url() {
        let emitter = |toml: &str| {
            AppConfig::parse(toml)
                .unwrap()
                .llm
                .role(Role::Emitter)
                .unwrap()
        };
        let d = emitter("");
        assert_eq!(d.min_interval_ms, 0);
        assert!(d.prompt_cache, "default base_url is OpenRouter");
        let mistral = emitter("[llm]\nbase_url = \"https://api.mistral.ai\"");
        assert_eq!(mistral.min_interval_ms, 1100);
        assert!(!mistral.prompt_cache);
        let explicit = emitter("[llm]\nbase_url = \"https://api.mistral.ai\"\nmin_interval_ms = 0");
        assert_eq!(explicit.min_interval_ms, 0);
        let ollama = emitter("[llm]\nbase_url = \"http://localhost:11434\"");
        assert!(!ollama.prompt_cache);
        assert!(ollama.local);
        // An endpoint no preset knows: loopback still counts as local, and
        // the model must be named because no preset can supply one.
        let custom =
            emitter("[llm]\nbase_url = \"http://127.0.0.1:9999\"\n[llm.emitter]\nmodel = \"x\"");
        let err = AppConfig::parse("[llm]\nbase_url = \"http://127.0.0.1:9999\"")
            .unwrap()
            .llm
            .role(Role::Emitter)
            .unwrap_err();
        assert!(err.contains("matches no preset"), "{err}");
        assert!(custom.local);
        assert!(!custom.prompt_cache);
        assert_eq!(custom.min_interval_ms, 0);
    }

    #[test]
    fn a_named_preset_supplies_url_key_env_and_default_model() {
        let cfg = AppConfig::parse("[llm]\nprovider = \"ollama\"").unwrap();
        for t in cfg.llm.roles().unwrap() {
            assert_eq!(t.model, "qwen2.5:3b", "{:?}", t.role);
            assert_eq!(t.base_url.as_deref(), Some("http://localhost:11434"));
            assert_eq!(t.api_key_env, "OLLAMA_API_KEY");
            assert!(t.local);
            assert!(!t.prompt_cache);
        }
    }

    #[test]
    fn preset_fields_can_be_overridden_one_at_a_time() {
        let cfg = AppConfig::parse(
            "[llm]\nprovider = \"ollama\"\nbase_url = \"http://gpu-box:11434\"\n[llm.emitter]\nmodel = \"gemma3:4b\"\n",
        )
        .unwrap();
        let e = cfg.llm.role(Role::Emitter).unwrap();
        assert_eq!(
            e.model, "gemma3:4b",
            "a colon in a model id is not a prefix"
        );
        assert_eq!(e.base_url.as_deref(), Some("http://gpu-box:11434"));
        assert_eq!(
            e.api_key_env, "OLLAMA_API_KEY",
            "preset still supplies the key env"
        );
        // And the summarizer follows the emitter, which is what it falls
        // back to when it names no model of its own.
        assert_eq!(cfg.llm.role(Role::Summarizer).unwrap().model, "gemma3:4b");
    }

    #[test]
    fn a_role_prefix_points_one_role_at_another_provider() {
        let cfg = AppConfig::parse(
            "[llm]\nprovider = \"ollama\"\n[llm.summarizer]\nmodel = \"mistral:mistral-small-latest\"\n",
        )
        .unwrap();
        let e = cfg.llm.role(Role::Emitter).unwrap();
        assert_eq!(e.base_url.as_deref(), Some("http://localhost:11434"));
        let r = cfg.llm.role(Role::Summarizer).unwrap();
        assert_eq!(r.model, "mistral-small-latest");
        assert_eq!(r.base_url.as_deref(), Some("https://api.mistral.ai"));
        assert_eq!(r.api_key_env, "MISTRAL_API_KEY");
        assert_eq!(r.min_interval_ms, 1100);
        assert!(!r.local);
    }

    #[test]
    fn a_bare_provider_name_as_the_model_means_its_default() {
        let cfg = AppConfig::parse("[llm.emitter]\nmodel = \"ollama:\"").unwrap();
        let e = cfg.llm.role(Role::Emitter).unwrap();
        assert_eq!(e.model, "qwen2.5:3b");
        assert_eq!(e.base_url.as_deref(), Some("http://localhost:11434"));
    }

    #[test]
    fn unknown_provider_is_a_readable_error_not_a_silent_fallback() {
        let cfg = AppConfig::parse("[llm]\nprovider = \"ollamma\"").unwrap();
        let err = cfg.llm.role(Role::Emitter).unwrap_err();
        assert!(err.contains("ollamma"), "{err}");
        assert!(err.contains("ollama"), "lists the known names: {err}");
    }

    #[test]
    fn a_provider_without_a_default_model_demands_one() {
        let cfg = AppConfig::parse("[llm]\nprovider = \"openai\"").unwrap();
        let err = cfg.llm.role(Role::Emitter).unwrap_err();
        assert!(err.contains("[llm.emitter]"), "{err}");
        let ok = AppConfig::parse("[llm]\nprovider = \"openai\"\n[llm.emitter]\nmodel = \"some-model\"\n[llm.summarizer]\nmodel = \"some-model\"\n").unwrap();
        assert_eq!(ok.llm.role(Role::Emitter).unwrap().model, "some-model");
        assert_eq!(
            ok.llm.role(Role::Summarizer).unwrap().model,
            "some-model",
            "summarizer inherits the emitter"
        );
    }

    #[test]
    fn env_overrides_repoint_every_role() {
        let mut cfg = AppConfig::parse(
            "[llm]\nprovider = \"mistral\"\n[llm.emitter]\nmodel = \"mistral-small-latest\"\n",
        )
        .unwrap();
        cfg.llm
            .apply_overrides(Some("ollama".into()), Some("qwen2.5:3b".into()));
        for t in cfg.llm.roles().unwrap() {
            assert_eq!(t.model, "qwen2.5:3b");
            assert_eq!(t.base_url.as_deref(), Some("http://localhost:11434"));
            assert_eq!(t.api_key_env, "OLLAMA_API_KEY");
        }
        // Switching backends drops the old backend's model ids: asking
        // Ollama for "google/gemini-3.8-flash" is a 404, not a swap.
        let mut cloud = AppConfig::parse(
            "[llm]\nprovider = \"openrouter\"\n[llm.emitter]\nmodel = \"google/gemini-3.8-flash\"\n[llm.summarizer]\nmodel = \"google/gemini-3.8-flash\"\n",
        )
        .unwrap();
        cloud.llm.apply_overrides(Some("ollama".into()), None);
        for t in cloud.llm.roles().unwrap() {
            assert_eq!(t.model, "qwen2.5:3b", "{:?}", t.role);
            assert_eq!(t.base_url.as_deref(), Some("http://localhost:11434"));
        }
        // Naming the provider it is already on changes nothing.
        let mut same = AppConfig::parse(
            "[llm]\nprovider = \"openrouter\"\n[llm.emitter]\nmodel = \"google/gemini-3.8-flash\"\n",
        )
        .unwrap();
        same.llm.apply_overrides(Some("openrouter".into()), None);
        assert_eq!(
            same.llm.role(Role::Emitter).unwrap().model,
            "google/gemini-3.8-flash"
        );
        // An explicit NS_MODEL still wins over the preset default.
        let mut both = AppConfig::parse("[llm]\nprovider = \"openrouter\"").unwrap();
        both.llm
            .apply_overrides(Some("ollama".into()), Some("gemma3:4b".into()));
        assert_eq!(both.llm.role(Role::Emitter).unwrap().model, "gemma3:4b");
    }

    #[test]
    fn a_local_target_needs_no_key_a_remote_one_does() {
        let local = AppConfig::parse("[llm]\nprovider = \"ollama\"")
            .unwrap()
            .llm
            .role(Role::Emitter)
            .unwrap();
        let env = |name: &str| std::env::var(name).ok();
        assert_eq!(local.key(&env).as_deref(), Some("local"));
        let remote = AppConfig::parse(
            "[llm]\nprovider = \"mistral\"\napi_key_env = \"NS_TEST_KEY_ENV_THAT_IS_UNSET\"",
        )
        .unwrap()
        .llm
        .role(Role::Emitter)
        .unwrap();
        assert_eq!(remote.key(&env), None);
    }

    #[test]
    fn empty_config_gets_all_defaults() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(
            cfg.llm.role(Role::Emitter).unwrap().model,
            "openrouter/free"
        );
        assert_eq!(
            cfg.llm.role(Role::Summarizer).unwrap().model,
            "openrouter/free"
        );
        assert_eq!(cfg.engine.max_iterations, 5);
        assert_eq!(cfg.engine.max_emit_retries, 3);
        assert_eq!(cfg.store.path, "ns.sqlite");
        assert!(cfg.http_components.is_empty());
    }

    /// The shipped example must parse and resolve — it is the first thing
    /// anyone copies.
    #[test]
    fn config_example_parses_and_resolves_every_role() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
        let text = std::fs::read_to_string(path).expect("config.example.toml");
        let cfg = AppConfig::parse(&text).expect("example parses");
        for t in cfg.llm.roles().expect("example resolves") {
            assert!(!t.model.is_empty());
        }
    }

    /// One-process plan C4: the example's `[admin]` parses, and says the address the page has
    /// without it, read whole or on its own.
    #[test]
    fn config_example_admin_section_is_the_default_address() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
        let text = std::fs::read_to_string(path).expect("config.example.toml");
        let cfg = AppConfig::parse(&text).expect("example parses");
        assert!(text.contains("\n[admin]"), "the example has [admin]");
        assert_eq!(cfg.admin.listen, DEFAULT_ADMIN_LISTEN);
        assert_eq!(AdminSection::listen_of(&text), DEFAULT_ADMIN_LISTEN);
    }

    /// DS-7: the example's `[datastore]` is commented out, so the test above
    /// never reads it. Uncommented, it must pass the datastore's own checks.
    #[test]
    fn config_example_datastore_section_checks_once_uncommented() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../config.example.toml");
        let text = std::fs::read_to_string(path).expect("config.example.toml");
        let section: String = text
            .lines()
            .skip_while(|l| l.trim_end() != "# [datastore]")
            .take_while(|l| !l.trim().is_empty())
            .map(|l| {
                let l = l.strip_prefix('#').unwrap_or(l);
                format!("{}\n", l.strip_prefix(' ').unwrap_or(l))
            })
            .collect();
        let ds =
            nsdatastore::DatastoreConfig::from_text(&section).expect("the example section checks");
        assert_eq!(ds.index_prefix.as_str(), "repasovnik");
        let nsdatastore::SourceConfig::PrestaShop(source) = &ds.source;
        assert_eq!(source.order_lines(), nsdatastore::OrderLines::On);
        assert!(source.condition("open_box").is_some());
        assert!(ds.live_stock.is_some());
    }

    /// M11 T0.1, the exit criterion: a bare `[llm.emitter]` produces today's
    /// request. All four fields default to None, and None folded onto a
    /// role's default shape is that shape.
    #[test]
    fn role_shaping_fields_default_to_none() {
        let cfg = AppConfig::parse("[llm]\nprovider = \"openrouter\"\n[llm.emitter]\n").unwrap();
        for role in [Role::Emitter, Role::Summarizer, Role::Summarizer] {
            let shaping = cfg.llm.shaping(role).expect("an empty section parses");
            assert_eq!(shaping, nsllm::provider::RoleShaping::default(), "{role:?}");
        }
        let base = nsllm::provider::RequestShape::pinned(4096);
        let (shape, note) = cfg
            .llm
            .shape(Role::Emitter, "google/gemini-3.8-flash", base.clone())
            .unwrap();
        assert_eq!(shape, base);
        assert!(note.is_none());
        let mut req = serde_json::json!({"model": "google/gemini-3.8-flash"});
        shape.apply(&mut req);
        assert_eq!(req["temperature"], 0);
        assert_eq!(req["max_tokens"], 4096);
        assert!(req.get("reasoning").is_none(), "{req}");

        // Set, they arrive as written.
        let cfg = AppConfig::parse(
            "[llm.emitter]\nreasoning = \"low\"\nmax_tokens = 2048\n\
             sampling = \"none\"\nthinking = false\n",
        )
        .unwrap();
        let shaping = cfg.llm.shaping(Role::Emitter).unwrap();
        assert_eq!(shaping.reasoning.as_deref(), Some("low"));
        assert_eq!(shaping.max_tokens, Some(2048));
        assert_eq!(shaping.sampling, Some(nsllm::provider::Sampling::None));
        assert_eq!(shaping.thinking, Some(false));
        // and only for the role that set them.
        assert_eq!(
            cfg.llm.shaping(Role::Summarizer).unwrap(),
            nsllm::provider::RoleShaping::default()
        );
    }

    /// A typo is a startup error naming the section, like every other knob
    /// in this file — not a silently dropped shape.
    #[test]
    fn unknown_shaping_values_are_rejected_at_parse() {
        let cfg = AppConfig::parse("[llm.summarizer]\nreasoning = \"maximum\"\n").unwrap();
        let err = cfg.llm.shaping(Role::Summarizer).unwrap_err();
        assert!(err.starts_with("[llm.summarizer]"), "{err}");
        assert!(
            err.contains("maximum") && err.contains("\"medium\""),
            "{err}"
        );

        let cfg = AppConfig::parse("[llm.summarizer]\nsampling = \"off\"\n").unwrap();
        let err = cfg.llm.shaping(Role::Summarizer).unwrap_err();
        assert!(err.starts_with("[llm.summarizer]"), "{err}");
        assert!(err.contains("off") && err.contains("\"none\""), "{err}");
    }

    /// T0.3 as the operator meets it: a config that only names Sonnet gets
    /// a request without `temperature`, and one line saying so.
    #[test]
    fn a_config_naming_sonnet_resolves_to_a_sampling_free_shape() {
        let cfg = AppConfig::parse(
            "[llm]\nprovider = \"openrouter\"\n\
             [llm.emitter]\nmodel = \"anthropic/claude-sonnet-5\"\n",
        )
        .unwrap();
        let target = cfg.llm.role(Role::Emitter).unwrap();
        let (shape, note) = cfg
            .llm
            .shape(
                Role::Emitter,
                &target.model,
                nsllm::emitter::default_shape(),
            )
            .unwrap();
        assert!(shape.temperature.is_none());
        let line = note.expect("the coercion is announced");
        assert!(line.contains("anthropic/claude-sonnet-5") && line.contains("emitter"));
    }

    #[test]
    fn bad_toml_is_a_readable_error() {
        assert!(AppConfig::parse("[llm").is_err());
    }

    /// M9 T5.2. Default empty — which is the pre-M9 summarizer prompt byte
    /// for byte — and a plain list when set.
    #[test]
    fn summary_guidelines_parse_as_a_list() {
        let cfg = AppConfig::parse("").unwrap();
        assert!(cfg.memory.summary_guidelines.is_empty());
        let cfg = AppConfig::parse(
            "[memory]\nsummary_guidelines = [\"Keep `topic` to one clause.\", \"Name who asked.\"]\n",
        )
        .unwrap();
        assert_eq!(
            cfg.memory.summary_guidelines,
            vec![
                "Keep `topic` to one clause.".to_string(),
                "Name who asked.".to_string()
            ]
        );
    }

    #[test]
    fn summarizer_role_falls_back_to_emitter_and_global_provider() {
        let cfg = AppConfig::parse(
            "[llm]\nbase_url = \"https://api.mistral.ai\"\napi_key_env = \"MISTRAL_API_KEY\"\n[llm.emitter]\nmodel = \"mistral-small-latest\"\n",
        )
        .unwrap();
        let s = cfg.llm.role(Role::Summarizer).unwrap();
        assert_eq!(s.model, "mistral-small-latest");
        assert_eq!(s.base_url.as_deref(), Some("https://api.mistral.ai"));
        assert_eq!(s.api_key_env, "MISTRAL_API_KEY");

        let cfg = AppConfig::parse(
            "[llm.summarizer]\nmodel = \"qwen2.5:3b\"\nbase_url = \"http://localhost:11434\"\napi_key_env = \"OLLAMA_API_KEY\"\n",
        )
        .unwrap();
        let s = cfg.llm.role(Role::Summarizer).unwrap();
        assert_eq!(s.model, "qwen2.5:3b");
        assert_eq!(s.base_url.as_deref(), Some("http://localhost:11434"));
        assert_eq!(s.api_key_env, "OLLAMA_API_KEY");
        // …and the shorter spelling of the same swap.
        let cfg = AppConfig::parse("[llm.summarizer]\nmodel = \"ollama:qwen2.5:3b\"\n").unwrap();
        assert_eq!(cfg.llm.role(Role::Summarizer).unwrap(), s);
        assert_eq!(cfg.memory.summary_every_turns, 4);
        assert_eq!(cfg.memory.summary_rebuild_every, 3);
        let off = AppConfig::parse("[memory]\nsummary_every_turns = 0\n").unwrap();
        assert_eq!(off.memory.summary_every_turns, 0);
    }

    /// The cap M7 left as a `const`: a default deployment sees exactly the
    /// number the engine was measured at, and a deployment whose tools
    /// produce something else can say so without a rebuild.
    #[test]
    fn tool_result_max_chars_defaults_to_the_engine_constant_and_parses() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(
            cfg.memory.tool_result_max_chars,
            nsengine::trace::DEFAULT_TOOL_RESULT_MAX_CHARS
        );
        assert_eq!(cfg.memory.tool_result_max_chars, 1200);
        let cfg = AppConfig::parse("[memory]\ntool_result_max_chars = 400\n").unwrap();
        assert_eq!(cfg.memory.tool_result_max_chars, 400);
        // The other M7 knob, asserted beside it: both are settable now, and
        // a regression that unwires one should not be reported as passing
        // because the other still parses.
        let cfg = AppConfig::parse("[memory]\ntrace_verbatim_lines = 2\n").unwrap();
        assert_eq!(cfg.memory.trace_verbatim_lines, 2);
    }

    /// Absent `[models]` is the normal case and must mean "reach for
    /// nothing": the service is a machine-local convenience, and a config
    /// written before it existed has to keep behaving as it did.
    #[test]
    fn models_section_is_off_unless_asked_for() {
        let cfg = AppConfig::parse("").unwrap();
        assert!(!cfg.models.enabled);
        assert_eq!(cfg.models.base_url, "http://127.0.0.1:7374");
        assert_eq!(cfg.models.timeout_ms, 2000);

        // Naming the section is not the same as switching it on.
        let cfg = AppConfig::parse("[models]\n").unwrap();
        assert!(!cfg.models.enabled);
        assert_eq!(cfg.models.evaluate_budget_turns, 40);

        let cfg = AppConfig::parse(
            "[models]\nenabled = true\nbase_url = \"http://127.0.0.1:9999\"\ntimeout_ms = 500\n",
        )
        .unwrap();
        assert!(cfg.models.enabled);
        assert_eq!(cfg.models.base_url, "http://127.0.0.1:9999");
        assert_eq!(cfg.models.timeout_ms, 500);
    }

    /// M9 T1.3. The grading budget is settable, and it reaches the pass.
    #[test]
    fn evaluate_budget_turns_parses_and_reaches_the_pass() {
        let cfg = AppConfig::parse("[models]\nevaluate_budget_turns = 7\n").unwrap();
        assert_eq!(cfg.models.evaluate_budget_turns, 7);
        let pc = cfg.evolution.pass_config(true, &cfg.memory, &cfg.models);
        assert_eq!(pc.evaluate.budget_turns, 7);
        // And the gate's default belief is the symbolic baseline.
        assert_eq!(pc.authoritative_evaluator, "symbolic");
    }

    /// M10 T5.3. The κ threshold is a key with a default, and it reaches the
    /// pass — the two halves of "honoured" that a config test can settle.
    #[test]
    fn evaluator_min_kappa_defaults_to_four_tenths_and_reaches_the_pass() {
        let cfg = AppConfig::parse("").unwrap();
        assert!((cfg.models.evaluator_min_kappa - 0.4).abs() < 1e-12);
        assert!(
            (cfg.evolution
                .pass_config(true, &cfg.memory, &cfg.models)
                .evaluator_min_kappa
                - 0.4)
                .abs()
                < 1e-12
        );

        let cfg = AppConfig::parse("[models]\nevaluator_min_kappa = 0.62\n").unwrap();
        assert!((cfg.models.evaluator_min_kappa - 0.62).abs() < 1e-12);
        let pc = cfg.evolution.pass_config(true, &cfg.memory, &cfg.models);
        assert!((pc.evaluator_min_kappa - 0.62).abs() < 1e-12);
    }

    /// M9 T4.4. The two fitness knobs sit beside `fact_stale_days` in
    /// `[memory]` — they answer the same question, when a fact stops earning
    /// its place — and they reach the pass together with the pinned prefixes,
    /// which is what keeps the user's own name out of the demote set.
    #[test]
    fn fitness_knobs_parse_and_reach_the_pass() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(cfg.memory.fitness_min_exposures, 8);
        assert!(!cfg.memory.fitness_demote, "reports before it demotes");
        let pc = cfg.evolution.pass_config(true, &cfg.memory, &cfg.models);
        assert_eq!(pc.fitness_min_exposures, 8);
        assert!(!pc.fitness_demote);
        assert_eq!(pc.pinned_prefixes, vec!["user.".to_string()]);
        assert_eq!(pc.fact_stale_days, 90);

        let cfg = AppConfig::parse(
            "[memory]\nfitness_min_exposures = 3\nfitness_demote = true\npinned_prefixes = [\"me.\"]\n",
        )
        .unwrap();
        let pc = cfg.evolution.pass_config(false, &cfg.memory, &cfg.models);
        assert_eq!(pc.fitness_min_exposures, 3);
        assert!(pc.fitness_demote);
        assert_eq!(pc.pinned_prefixes, vec!["me.".to_string()]);
    }

    #[test]
    fn memory_section_defaults_and_parses() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(cfg.memory.window_turns, 6);
        assert_eq!(cfg.memory.facts_in_context, 10);
        assert_eq!(cfg.memory.pinned_prefixes, vec!["user.".to_string()]);
        assert_eq!(cfg.memory.fact_stale_days, 90);
        assert_eq!(cfg.memory.caps(), nscore::Caps::default());
        // M9 T2.1/T2.2: the block renders by default, the interceptor does
        // not fire until T0.4's arm has priced it.
        assert_eq!(cfg.memory.obligations_max, 5);
        assert!(!cfg.memory.obligation_check);
        assert_eq!(cfg.memory.guidance_max, 6);
        let tuned = AppConfig::parse(
            "[memory]\nobligations_max = 2\nobligation_check = true\nguidance_max = 3\n",
        )
        .unwrap();
        assert_eq!(tuned.memory.obligations_max, 2);
        assert!(tuned.memory.obligation_check);
        assert_eq!(tuned.memory.guidance_max, 3);
        // M9 T3.1: the activation prior ships inert. A config that never
        // heard of it must rank exactly as it did before M9.
        assert_eq!(cfg.memory.activation_weight, 0.5);
        assert_eq!(cfg.memory.activation_half_life_days, 7.0);
        let prior = AppConfig::parse(
            "[memory]\nactivation_weight = 0.5\nactivation_half_life_days = 14.0\n",
        )
        .unwrap();
        assert_eq!(prior.memory.activation_weight, 0.5);
        assert_eq!(prior.memory.activation_half_life_days, 14.0);
        let cfg = AppConfig::parse("[memory]\nwindow_turns = 2\nrecord_max_chars = 50\n").unwrap();
        assert_eq!(cfg.memory.window_turns, 2);
        assert_eq!(cfg.memory.caps().record_max_chars, 50);
        assert_eq!(cfg.memory.caps().line_max_chars, 120);
        assert!(cfg.memory.reply_grounding_check);
        let cfg = AppConfig::parse("[memory]\nreply_grounding_check = false\n").unwrap();
        assert!(!cfg.memory.reply_grounding_check);
        assert_eq!(
            cfg.memory.remember_residual().unwrap(),
            nsengine::turn::RememberResidual::Flag
        );
        let cfg = AppConfig::parse("[memory]\nremember_residual = \"never\"\n").unwrap();
        assert_eq!(
            cfg.memory.remember_residual().unwrap(),
            nsengine::turn::RememberResidual::Never
        );
        let cfg = AppConfig::parse("[memory]\nremember_residual = \"maybe\"\n").unwrap();
        assert!(cfg.memory.remember_residual().is_err());
    }

    /// `[engine] worker_slots` defaults to the CLI's one slot, takes a larger
    /// number, and refuses 0 — which would park every turn forever — by name.
    #[test]
    fn engine_worker_slots_defaults_to_one_and_rejects_zero() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(cfg.engine.worker_slots().unwrap(), 1);
        let cfg = AppConfig::parse("[engine]\nmax_iterations = 5\nmax_emit_retries = 3\n").unwrap();
        assert_eq!(cfg.engine.worker_slots().unwrap(), 1);
        let cfg = AppConfig::parse(
            "[engine]\nmax_iterations = 5\nmax_emit_retries = 3\nworker_slots = 4\n",
        )
        .unwrap();
        assert_eq!(cfg.engine.worker_slots().unwrap(), 4);
        let cfg = AppConfig::parse(
            "[engine]\nmax_iterations = 5\nmax_emit_retries = 3\nworker_slots = 0\n",
        )
        .unwrap();
        let err = cfg.engine.worker_slots().unwrap_err();
        assert!(err.contains("[engine] worker_slots"), "{err}");
    }

    /// `[engine]` with its two required keys and one more line.
    fn engine_toml(line: &str) -> String {
        format!("[engine]\nmax_iterations = 5\nmax_emit_retries = 3\n{line}\n")
    }

    /// Plan B6. What a slot overlaps is waiting, not requests, so serving
    /// does not inherit the terminal's one slot: the second client to speak
    /// would otherwise queue behind the first one's model calls.
    #[test]
    fn serve_mode_defaults_to_more_than_one_worker_slot() {
        let cfg = AppConfig::parse("").unwrap();
        let slots = cfg.engine.slots_for(true).unwrap();
        assert!(
            slots > 1,
            "serve must overlap turns by default, got {slots}"
        );
        assert_eq!(slots, 4);
        // And the ceiling every bot in the process shares.
        assert_eq!(cfg.engine.shard_worker_slots().unwrap(), 16);
        let cfg = AppConfig::parse(&engine_toml("serve_worker_slots = 9")).unwrap();
        assert_eq!(cfg.engine.slots_for(true).unwrap(), 9);
        let cfg = AppConfig::parse(&engine_toml("serve_worker_slots = 0")).unwrap();
        let err = cfg.engine.slots_for(true).unwrap_err();
        assert!(err.contains("[engine] serve_worker_slots"), "{err}");
        let cfg = AppConfig::parse(&engine_toml("shard_worker_slots = 0")).unwrap();
        let err = cfg.engine.shard_worker_slots().unwrap_err();
        assert!(err.contains("[engine] shard_worker_slots"), "{err}");
    }

    /// Plan B6, the other half: the terminal is unchanged. One slot, even
    /// when the serve knob names a larger number.
    #[test]
    fn cli_mode_still_defaults_to_one_worker_slot() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(cfg.engine.slots_for(false).unwrap(), 1);
        let cfg = AppConfig::parse(&engine_toml("serve_worker_slots = 9")).unwrap();
        assert_eq!(cfg.engine.slots_for(false).unwrap(), 1);
        // `worker_slots` is still what the terminal reads when it is set.
        let cfg =
            AppConfig::parse(&engine_toml("worker_slots = 3\nserve_worker_slots = 9")).unwrap();
        assert_eq!(cfg.engine.slots_for(false).unwrap(), 3);
        let cfg = AppConfig::parse(&engine_toml("worker_slots = 0")).unwrap();
        let err = cfg.engine.slots_for(false).unwrap_err();
        assert!(err.contains("[engine] worker_slots"), "{err}");
    }

    #[test]
    fn templates_section_parses_and_defaults_empty() {
        let cfg = AppConfig::parse("[templates]\ncant_help = \"Sorry.\"\n").unwrap();
        assert_eq!(
            cfg.templates.get("cant_help").map(String::as_str),
            Some("Sorry.")
        );
        assert!(AppConfig::parse("").unwrap().templates.is_empty());
    }

    #[test]
    fn evolution_section_defaults_and_parses() {
        let cfg = AppConfig::parse("").unwrap();
        assert!(cfg.evolution.enabled);
        assert_eq!(cfg.evolution.learned_path, "learned.toml");
        assert_eq!(
            cfg.evolution.idle_after(),
            Some(std::time::Duration::from_secs(300))
        );
        let cfg =
            AppConfig::parse("[evolution]\nenabled = false\nprobe_budget_turns = 7\n").unwrap();
        assert_eq!(cfg.evolution.idle_after(), None);
        assert_eq!(
            cfg.evolution
                .pass_config(true, &cfg.memory, &cfg.models)
                .probe_budget_turns,
            7
        );
        assert!(
            cfg.evolution
                .pass_config(true, &cfg.memory, &cfg.models)
                .dry_run
        );
        let cfg = AppConfig::parse("[evolution]\nidle_after_secs = 0\n").unwrap();
        assert_eq!(cfg.evolution.idle_after(), None);
    }

    /// Plan A6, the CLI invariant: a config written before `auth` existed
    /// means shared auth with today's token, and a config with no `[auth]`
    /// section at all names no keys. `jwt` is only ever reached by asking
    /// for it.
    #[test]
    fn auth_defaults_to_shared_so_todays_config_is_unchanged() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(cfg.serve.auth, AuthMode::Shared);
        assert_eq!(cfg.serve.hello_timeout_ms, 5_000);
        assert_eq!(cfg.auth, AuthSection::default());
        assert!(cfg.auth.signing_key_envs.is_empty());
        assert_eq!(cfg.auth.iat_floor, 0);
        // The whole `[serve]` table is still the default one: two new keys
        // did not move any other.
        assert_eq!(cfg.serve, ServeSection::default());

        // A config that sets `[serve] listen` alone — the shape every
        // deployment before A6 has — still gets shared auth.
        let cfg = AppConfig::parse("[serve]\nlisten = \"127.0.0.1:7400\"\n").unwrap();
        assert_eq!(cfg.serve.auth, AuthMode::Shared);

        // Asked for, both parse, and `[auth]` is read beside them.
        let cfg = AppConfig::parse(
            "[serve]\nauth = \"jwt\"\nhello_timeout_ms = 250\n\
             [auth]\nsigning_key_envs = [\"NOW\", \"BEFORE\"]\niat_floor = 1700000000\n",
        )
        .unwrap();
        assert_eq!(cfg.serve.auth, AuthMode::Jwt);
        assert_eq!(cfg.serve.hello_timeout_ms, 250);
        assert_eq!(cfg.auth.signing_key_envs, ["NOW", "BEFORE"]);
        assert_eq!(cfg.auth.iat_floor, 1_700_000_000);

        // A mode nobody implements is refused rather than defaulted.
        assert!(AppConfig::parse("[serve]\nauth = \"none\"\n").is_err());
    }

    /// `[serve]` defaults to loopback 7375, `NS_SERVE_TOKEN`, eight
    /// connections and no remote bind; each field parses on its own, and
    /// the token is read from the named variable, trimmed, blank meaning
    /// unset.
    /// `[admin] listen` defaults to `127.0.0.1:7777`, the address `ns-app admin` always took, and
    /// parses when given (one-process plan C2a).
    #[test]
    fn admin_listen_defaults_and_parses() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(cfg.admin, AdminSection::default());
        assert_eq!(cfg.admin.listen, "127.0.0.1:7777");
        let cfg = AppConfig::parse("[admin]\nlisten = \"127.0.0.1:7800\"\n").unwrap();
        assert_eq!(cfg.admin.listen, "127.0.0.1:7800");
    }

    /// Serve reads the page's address before it knows whether the config loads: a key given is
    /// read even when another section would not load, and a file that is not TOML, or has no such
    /// key, gives the fallback (3d).
    #[test]
    fn admin_listen_of_reads_the_key_alone_and_falls_back() {
        let given = "[admin]\nlisten = \"127.0.0.1:7801\"\n[llm]\nprovider = 5\n";
        assert!(AppConfig::parse(given).is_err(), "the rest does not load");
        assert_eq!(AdminSection::listen_of(given), "127.0.0.1:7801");
        assert_eq!(
            AdminSection::listen_of("[llm\nprovider = "),
            DEFAULT_ADMIN_LISTEN
        );
        assert_eq!(AdminSection::listen_of("[serve]\n"), DEFAULT_ADMIN_LISTEN);
        assert_eq!(
            AdminSection::listen_of("[admin]\nlisten = 7\n"),
            DEFAULT_ADMIN_LISTEN
        );
    }

    #[test]
    fn serve_section_defaults_and_parses() {
        let cfg = AppConfig::parse("").unwrap();
        assert_eq!(cfg.serve, ServeSection::default());
        assert_eq!(cfg.serve.listen, "127.0.0.1:7375");
        assert_eq!(cfg.serve.token_env, "NS_SERVE_TOKEN");
        assert_eq!(cfg.serve.max_connections, 8);
        assert!(!cfg.serve.allow_remote);

        let cfg = AppConfig::parse(
            "[serve]\nlisten = \"0.0.0.0:9000\"\ntoken_env = \"MY_TOKEN\"\n\
             max_connections = 2\nallow_remote = true\n",
        )
        .unwrap();
        assert_eq!(cfg.serve.listen, "0.0.0.0:9000");
        assert_eq!(cfg.serve.token_env, "MY_TOKEN");
        assert_eq!(cfg.serve.max_connections, 2);
        assert!(cfg.serve.allow_remote);

        let cfg = AppConfig::parse("[serve]\nmax_connections = 3\n").unwrap();
        assert_eq!(
            cfg.serve.listen, "127.0.0.1:7375",
            "the rest keep their defaults"
        );
        assert_eq!(cfg.serve.max_connections, 3);

        // A variable no other test touches, so this cannot race one.
        let cfg =
            AppConfig::parse("[serve]\ntoken_env = \"NS_TEST_SERVE_TOKEN_2026_09_10\"\n").unwrap();
        let env = |name: &str| std::env::var(name).ok();
        std::env::remove_var("NS_TEST_SERVE_TOKEN_2026_09_10");
        assert_eq!(cfg.serve.token(&env), None);
        std::env::set_var("NS_TEST_SERVE_TOKEN_2026_09_10", "  ");
        assert_eq!(cfg.serve.token(&env), None, "blank is unset");
        std::env::set_var("NS_TEST_SERVE_TOKEN_2026_09_10", " s3cret ");
        assert_eq!(cfg.serve.token(&env).as_deref(), Some("s3cret"));
        std::env::remove_var("NS_TEST_SERVE_TOKEN_2026_09_10");
    }

    /// Absent is "no desktop"; present needs an address, and the token is an
    /// env var name, never the token.
    #[test]
    fn pointer_section_is_optional_and_env_addr_repoints_it() {
        let cfg = AppConfig::parse("").unwrap();
        assert!(cfg.pointer.is_none());
        assert!(cfg.pointer_target(None).is_none());
        // One export tries a machine without a config edit.
        let t = cfg.pointer_target(Some("10.0.0.5:7373".into())).unwrap();
        assert_eq!(t.addr, "10.0.0.5:7373");
        assert_eq!(t.token_env, "NS_POINTER_TOKEN");

        let cfg =
            AppConfig::parse("[pointer]\naddr = \"192.168.1.40:7373\"\ntoken_env = \"DESK_TOKEN\"")
                .unwrap();
        let t = cfg.pointer_target(None).unwrap();
        assert_eq!(t.addr, "192.168.1.40:7373");
        assert_eq!(t.token_env, "DESK_TOKEN");
        // The env address wins, the configured token env stays.
        let t = cfg.pointer_target(Some("127.0.0.1:7373".into())).unwrap();
        assert_eq!(t.addr, "127.0.0.1:7373");
        assert_eq!(t.token_env, "DESK_TOKEN");

        assert!(
            AppConfig::parse("[pointer]\ntoken_env = \"X\"").is_err(),
            "a section without an address is a mistake, not a default"
        );
    }

    /// The agent puts its two services one port apart, so a config that names
    /// only the pointer still finds the compose box.
    #[test]
    fn the_messages_service_is_derived_from_the_pointer_port() {
        let cfg = AppConfig::parse("[pointer]\naddr = \"127.0.0.1:7373\"").unwrap();
        let t = cfg.pointer_target(None).unwrap();
        assert_eq!(t.messages_target().as_deref(), Some("127.0.0.1:7374"));
    }

    #[test]
    fn an_explicit_messages_address_wins() {
        let cfg = AppConfig::parse(
            "[pointer]\naddr = \"10.0.0.5:7373\"\nmessages_addr = \"10.0.0.5:9999\"",
        )
        .unwrap();
        let t = cfg.pointer_target(None).unwrap();
        assert_eq!(t.messages_target().as_deref(), Some("10.0.0.5:9999"));
    }

    #[test]
    fn the_compose_box_can_be_switched_off() {
        let cfg =
            AppConfig::parse("[pointer]\naddr = \"127.0.0.1:7373\"\nmessages = false").unwrap();
        assert_eq!(cfg.pointer_target(None).unwrap().messages_target(), None);
    }

    /// `NS_POINTER_ADDR` repoints everything at another machine, so an override
    /// naming a port on the machine that was configured must not survive it.
    #[test]
    fn an_env_override_drops_a_stale_messages_address() {
        let cfg = AppConfig::parse(
            "[pointer]\naddr = \"10.0.0.5:7373\"\nmessages_addr = \"10.0.0.5:9999\"",
        )
        .unwrap();
        let t = cfg
            .pointer_target(Some("192.168.1.40:7373".into()))
            .unwrap();
        assert_eq!(t.messages_target().as_deref(), Some("192.168.1.40:7374"));
    }

    /// An IPv6 literal has colons of its own; the port is the rightmost one.
    #[test]
    fn an_ipv6_address_keeps_its_own_colons() {
        let cfg = AppConfig::parse("[pointer]\naddr = \"[::1]:7373\"").unwrap();
        let t = cfg.pointer_target(None).unwrap();
        assert_eq!(t.messages_target().as_deref(), Some("[::1]:7374"));
    }

    /// An address with no port cannot have one derived, and guessing would
    /// dial something arbitrary.
    #[test]
    fn an_underivable_address_yields_no_messages_service() {
        let cfg = AppConfig::parse("[pointer]\naddr = \"desktop.local\"").unwrap();
        assert_eq!(cfg.pointer_target(None).unwrap().messages_target(), None);
    }
}
