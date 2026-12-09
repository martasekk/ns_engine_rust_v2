//! The bots one deployment runs: `config.toml`, with each `[[bots]]` entry's own fields laid over
//! it (S3), and the shared library (`personas/`, `modules/`, `flows/`) the
//! names in it point at.
//!
//! Refusal is by name, at load. Assembly is already a gate (`HarnessBuilder::build` refuses a
//! missing slot, a duplicate slot and two tools claiming one name), and this keeps it one gate
//! rather than two: a bad bot id, a missing persona, module or flow, and a catalogue section that
//! does not check are all refused here, each naming the bot and the file, rather than silently
//! defaulted.

use crate::config::{AppConfig, EvolutionSection};
use std::borrow::Cow;
use std::path::Path;

/// The shared library, beside `config.toml`. A persona is prose; a module is a
/// file of `[[http_component]]` entries — literally the TOML you would
/// otherwise paste into each bot's config.
///
/// Files, and not a database: a file is reviewable and diffable, as
/// `config.toml` is.
pub const PERSONA_DIR: &str = "personas";
pub const MODULE_DIR: &str = "modules";
/// Where each listed bot's own files live, relative to the working directory: `bots/<id>/`.
/// Its flows are in `bots/<id>/flows/`, laid out as the shared `flows/` is (S5c).
pub const BOT_DIR: &str = "bots";

/// `bots/<id>/`, the root a bot's own flows are read from before the shared library. The id must
/// already be checked ([`valid_library_name`]): it becomes a path segment.
pub fn bot_flow_root(root: &Path, id: &str) -> std::path::PathBuf {
    root.join(BOT_DIR).join(id)
}

/// The fact scope of a serve session: its id after the first `/`, which is the
/// bot (`sales/web/u1` → `web/u1`), so the bots of one deployment share what they
/// learn about one customer. The channel stays in the scope, so a WhatsApp customer
/// and a web user never share facts. An id with no `/` is its own scope.
///
/// A web customer's conversation other than the default one
/// (`sales/web/u1/c2`, `SessionId::web_owner` naming another session) is
/// `web/{sub}/{bot}/{conversation}` (`web/u1/sales/c2`, conversations plan 3b,
/// Q14 b): the bot stays in it, because conversation ids are minted per bot,
/// and it starts with `web/` and has four segments, a shape no other session
/// yields. Every other kind's scope starts with its own kind (`shared/…`,
/// `cli/…`, `try/…`, `whatsapp/…`, `telegram/…`), and a default web session's
/// is `web/{sub}`, two segments. The session id itself would not do: the
/// shared-login session `shared/shared/web/u1/c1` has the scope
/// `shared/web/u1/c1`, the id of conversation `c1` of customer `u1` on a bot
/// named `shared`.
pub fn fact_scope(sid: &nscore::SessionId) -> Cow<'_, str> {
    match conversation_scope(sid) {
        Some(scope) => Cow::Owned(scope),
        None => Cow::Borrowed(
            sid.0
                .split_once('/')
                .map_or(sid.0.as_str(), |(_bot, rest)| rest),
        ),
    }
}

/// `web/{sub}/{bot}/{conversation}` for a 4-part web session, else `None`.
fn conversation_scope(sid: &nscore::SessionId) -> Option<String> {
    let owner = sid.web_owner().filter(|owner| owner != sid)?;
    let (bot, customer) = owner.0.split_once('/')?;
    let conversation = sid.0.strip_prefix(owner.0.as_str())?.strip_prefix('/')?;
    Some(format!("{customer}/{bot}/{conversation}"))
}

/// One module file: the same shape `[[http_component]]` has in the config,
/// so a module is moved into the library by cutting the entries out of a
/// config and pasting them into a file.
///
/// `deny_unknown_fields` because the failure it prevents is silent: a file
/// spelling the table `[[http_components]]`, or holding something else
/// entirely, would otherwise parse as a module with nothing in it, and the
/// bot that named it would simply not have the tools it was sold.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ModuleFile {
    #[serde(default, rename = "http_component")]
    http_components: Vec<nscomponents_std::http_tool::HttpToolConfig>,
}

/// A name in the library, which is also a file name.
///
/// The charset is the whole of the check, and it is the only thing standing
/// between `[library] persona = "…"` and an arbitrary file: the name is
/// joined onto `personas/` and read, so a value carrying `..` or a separator
/// would put a file from anywhere on the box into every prompt this bot
/// sends. Letters, digits, dashes and underscores leave no way to say it.
pub fn valid_library_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// One bot, resolved: the id it is addressed by and the config a factory
/// builds its engine from.
#[derive(Clone, PartialEq)]
pub struct BotConfig {
    pub id: String,
    pub app: AppConfig,
    /// The WhatsApp numbers this bot answers, with `app.whatsapp`'s secrets.
    pub whatsapp_numbers: Vec<String>,
    /// The variable holding this bot's Telegram token, when it is on Telegram (Telegram plan).
    pub telegram_token_env: Option<String>,
    /// Whether serve's web list holds this bot, so a web or TCP token may name it.
    pub web: bool,
    /// A hash of the values of this bot's own key variables (page plan 3d), never stored or
    /// shown: `app` stamps it where it loads the set; `load_bots` leaves it 0.
    pub own_keys: crate::diff::KeyStamp,
}

/// A bot set that refused itself, with the bot and the file named.
#[derive(Debug)]
pub enum BotError {
    /// The shared `config.toml` does not parse. No bot is loadable.
    Base(String),
    /// H5. The config names a persona or a module the library does not
    /// hold. Refused here rather than started without it: a bot whose
    /// persona silently failed to load would answer in the base's voice,
    /// and a bot missing a module would say it cannot do the thing it
    /// was bought for — both of which look like the model having a bad day
    /// rather than a file being absent.
    MissingFromLibrary {
        bot: String,
        /// "persona", "module" or "flow", for the message.
        kind: &'static str,
        name: String,
        /// The file it should have been.
        path: String,
    },
    /// A module file is there and is not a set of components.
    MalformedModule {
        bot: String,
        name: String,
        path: String,
        detail: String,
    },
    /// A flow the bot names that does not load or does not validate.
    MalformedFlow {
        bot: String,
        name: String,
        detail: String,
    },
    /// A library name that is not usable as a file name. Refused before it
    /// is joined onto a directory, because the join is what would turn
    /// `../../secrets` into a file read.
    BadLibraryName {
        bot: String,
        kind: &'static str,
        name: String,
    },
    /// Two modules this bot named define the same tool. Dropping one
    /// silently would leave an operator who had just added a module looking
    /// at a tool that still calls the old endpoint.
    ModuleToolClash {
        bot: String,
        tool: String,
        a: String,
        b: String,
    },
    /// DS-7: the bot's `[datastore]` section, read by
    /// `nsdatastore::DatastoreConfig`, does not check: an unknown `kind`, a
    /// missing `[datastore.source]`, a bad address or duration.
    Datastore { bot: String, detail: String },
    /// A `[[bots]]` entry that cannot be one: an id that is not a file name, or one that equals
    /// another bot's ignoring case.
    Bot { bot: String, detail: String },
    /// `[whatsapp]` is set and no bot lists a number. Its own variant so a reload can tell it
    /// from a file that does not load: there it closes the webhook (WhatsApp plan N9), while a
    /// start still refuses it.
    WhatsAppWithoutNumber,
}

impl std::fmt::Display for BotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Base(e) => write!(f, "config.toml: {e}"),
            Self::MissingFromLibrary {
                bot,
                kind,
                name,
                path,
            } => write!(
                f,
                "bot {bot:?}: {kind} {name:?} is not in the library — it should be \
                 {path}. A named {kind} that is not there is refused rather than skipped."
            ),
            Self::MalformedModule {
                bot,
                name,
                path,
                detail,
            } => write!(f, "bot {bot:?}: module {name:?}: {path}: {detail}"),
            Self::MalformedFlow { bot, name, detail } => {
                write!(f, "bot {bot:?}: flow {name:?}: {detail}")
            }
            Self::BadLibraryName { bot, kind, name } => write!(
                f,
                "bot {bot:?}: {name:?} is not usable as a {kind} name — letters, \
                 digits, dashes and underscores, because it names a file."
            ),
            Self::ModuleToolClash { bot, tool, a, b } => write!(
                f,
                "bot {bot:?}: modules {a:?} and {b:?} both define the tool {tool:?} — \
                 one would silently win, so neither is loaded."
            ),
            Self::Datastore { bot, detail } => write!(f, "bot {bot:?}: {detail}"),
            Self::Bot { bot, detail } => write!(f, "bot {bot:?}: {detail}"),
            Self::WhatsAppWithoutNumber => write!(
                f,
                "config.toml: [whatsapp] is set but no number is: give phone_number_id, or with \
                 [[bots]] list each number under its bot as whatsapp_numbers"
            ),
        }
    }
}

impl std::error::Error for BotError {}

/// Every bot `config.toml` configures (S3), in the order it lists them.
///
/// No `[[bots]]`, or `bots = []`, is one bot `local` from the file alone, with today's
/// `[evolution]` paths. Otherwise each `[[bots]]` entry is the file with that bot's own fields laid
/// over it: a field left out takes the file's value, `modules` replaces `[library] modules`, and a
/// bot that sets either persona field decides its persona, `persona_text` beating `persona`. Each
/// listed bot gets its own learned and ledger files, `<stem>.<id>.<ext>` of `[evolution]`'s.
pub fn load_bots(base_text: &str, root: &Path) -> Result<Vec<BotConfig>, BotError> {
    let table: toml::Table =
        toml::from_str(base_text).map_err(|e: toml::de::Error| BotError::Base(e.to_string()))?;
    check_entry_keys(&table)?;
    let mut base = AppConfig::parse(base_text).map_err(BotError::Base)?;
    let bots = std::mem::take(&mut base.bots);
    if bots.is_empty() {
        let id = crate::DEFAULT_BOT;
        resolve_library(&mut base, writes_its_own_persona(base_text), root, None, id)?;
        base.datastore = datastore_of(base_text, id)?;
        // The implicit bot too learns only from its own sessions (`local/...`; S4).
        base.evolution.session_prefix = Some(format!("{id}/"));
        let whatsapp_numbers = own_number(&base);
        if base.whatsapp.is_some() && whatsapp_numbers.is_empty() {
            return Err(unanswered_whatsapp());
        }
        let telegram_token_env = base
            .telegram
            .as_ref()
            .and_then(|t| named(Some(t.token_env.as_str())));
        return Ok(vec![BotConfig {
            id: id.to_string(),
            whatsapp_numbers,
            telegram_token_env,
            web: true,
            app: base,
            own_keys: crate::diff::KeyStamp::default(),
        }]);
    }
    check_bot_numbers(&base, &bots)?;
    check_bot_telegram(&base, &bots)?;
    for (i, bot) in bots.iter().enumerate() {
        if !valid_library_name(&bot.id) {
            return Err(BotError::Bot {
                bot: bot.id.clone(),
                detail: "an id is letters, digits, dashes and underscores, 1 to 64 of them, \
                         because it names the bot's learned and ledger files"
                    .to_string(),
            });
        }
        if let Some(first) = bots[..i]
            .iter()
            .find(|b| b.id.eq_ignore_ascii_case(&bot.id))
        {
            return Err(BotError::Bot {
                bot: bot.id.clone(),
                detail: format!(
                    "the bot {:?} has the same id ignoring case, and the two would share \
                     learned and ledger files on a case-insensitive disk",
                    first.id
                ),
            });
        }
    }
    // One read of the shared catalogue: it is the same section for every bot.
    let datastore = datastore_of(base_text, &bots[0].id)?;
    let base_keeps_its_persona = writes_its_own_persona(base_text);
    let mut set = Vec::with_capacity(bots.len());
    for (i, bot) in bots.into_iter().enumerate() {
        // Its `bots` stays the full list, so a reader can tell a listed bot from the implicit one.
        let mut app = bot_app(&table, &bot)?;
        let keep_inline = if own_persona_text(&bot).is_some() || bot.persona.is_some() {
            own_persona_text(&bot).is_some()
        } else {
            base_keeps_its_persona
        };
        let (learned, ledger) = bot_paths(&app.evolution, &bot.id);
        app.evolution.learned_path = learned;
        app.evolution.ledger_path = ledger;
        // Each bot learns from its own sessions only. Every session id starts with its bot
        // (`sales/web/...`, `local/shared/...`, `local/cli/...`; S4), one bot alone included.
        app.evolution.session_prefix = Some(format!("{}/", bot.id));
        // The store is shared, so its own upkeep (fact fitness, consolidation, digests, the
        // embeddings backfill) runs in one bot's pass: the first.
        app.evolution.store_wide = i == 0;
        // S5c: a listed bot's named flow is looked for in `bots/<id>/flows/` first.
        let own = bot_flow_root(root, &bot.id);
        resolve_library(&mut app, keep_inline, root, Some(&own), &bot.id)?;
        app.datastore = datastore.clone();
        set.push(BotConfig {
            id: bot.id,
            app,
            whatsapp_numbers: bot
                .whatsapp_numbers
                .iter()
                .map(|n| n.trim().to_string())
                .collect(),
            telegram_token_env: named(bot.telegram_token_env.as_deref()),
            web: bot.web,
            own_keys: crate::diff::KeyStamp::default(),
        });
    }
    check_intervals(&base.llm, &set)?;
    Ok(set)
}

/// Every setting a `[[bots]]` entry may set for itself, as the dotted path of Shared's own key
/// (page plan 3a, the (b) rows): the bot writes `memory.window_turns = 10` in its entry and
/// [`bot_app`] lays it over Shared's `[memory]`. `templates` stands for every key of that table.
///
/// Not here: `llm.emitter.model` (the bot's `model` is that setting), the store-wide `[memory]`
/// and `[evolution]` knobs and `[engine] shard_worker_slots` (one per process), and every other
/// section. A key outside this list is refused at load, naming the bot and the key.
pub const BOT_OVERRIDES: &[&str] = &[
    "llm.provider",
    "llm.base_url",
    "llm.api_key_env",
    "llm.min_interval_ms",
    "llm.prompt_cache",
    "llm.prompt_cache_emitter",
    "llm.schema_profile",
    "llm.act_and_answer",
    "llm.emitter.base_url",
    "llm.emitter.api_key_env",
    "llm.emitter.reasoning",
    "llm.emitter.max_tokens",
    "llm.emitter.sampling",
    "llm.emitter.thinking",
    "llm.summarizer.model",
    "llm.summarizer.base_url",
    "llm.summarizer.api_key_env",
    "llm.summarizer.reasoning",
    "llm.summarizer.max_tokens",
    "llm.summarizer.sampling",
    "llm.summarizer.thinking",
    "engine.max_iterations",
    "engine.max_emit_retries",
    "engine.confirm_irreversible",
    "engine.worker_slots",
    "engine.serve_worker_slots",
    "memory.window_turns",
    "memory.record_max_chars",
    "memory.line_max_chars",
    "memory.facts_in_context",
    "memory.reply_grounding_check",
    "memory.max_echo_ratio",
    "memory.remember_residual",
    "memory.pinned_max",
    "memory.relevant_max",
    "memory.summary_guidelines",
    "memory.obligations_max",
    "memory.obligation_check",
    "memory.guidance_max",
    "memory.archive_foreign_notes",
    "memory.trace_verbatim_lines",
    "memory.tool_result_max_chars",
    "memory.prompt_budget_tokens",
    "memory.budget_mode",
    "memory.show_budget_line",
    "memory.recall_sessions",
    "memory.summary_every_turns",
    "memory.summary_rebuild_every",
    "memory.summary_max_chars",
    "memory.summary_input_max_chars",
    "memory.recall_top_k",
    "memory.exemplars_max",
    "evolution.enabled",
    "evolution.idle_after_secs",
    "evolution.regression_budget",
    "evolution.probe_budget_turns",
    "evolution.max_notes",
    "evolution.regression_replay_cap",
    "evolution.reask_jaccard",
    "router.enabled",
    "router.recall_cues",
    "router.task_cues",
    "router.depth",
    "router.chat_tools",
    "chat.elements",
    "chat.labels.continue",
    "chat.labels.not_now",
    "chat.labels.confirm",
    "chat.labels.cancel",
    "chat.labels.choose",
    "chat.labels.please_send",
    "templates",
];

/// Keys of the overlay sections that a bot may not set: one per process (page plan 3a).
const SHARED_ONLY: &[&str] = &[
    "memory.activation_weight",
    "memory.activation_half_life_days",
    "memory.fact_stale_days",
    "memory.fitness_min_exposures",
    "memory.fitness_demote",
    "memory.pinned_prefixes",
    "engine.shard_worker_slots",
    "evolution.learned_path",
    "evolution.ledger_path",
    "evolution.embed_backfill_batch",
    "evolution.embed_backfill_batches",
];

/// The keys a `[[bots]]` entry takes besides its overlay tables (`BotSection`).
const BOT_KEYS: &[&str] = &[
    "id",
    "persona",
    "persona_text",
    "flow",
    "rest_flow",
    "modules",
    "whatsapp_numbers",
    "telegram_token_env",
    "web",
    "model",
    "name",
];

/// The sections of `config.toml` that are the process's alone, for the refusal's words.
const PROCESS_SECTIONS: &[&str] = &[
    "store",
    "http_component",
    "library",
    "groups",
    "models",
    "recall",
    "pointer",
    "serve",
    "admin",
    "auth",
    "http",
    "whatsapp",
    "telegram",
    "datastore",
    "bots",
];

/// The account keys of `[llm]`: a bot that sets one has its own provider account (page plan 3c).
const ACCOUNT_KEYS: &[&str] = &[
    "provider",
    "base_url",
    "api_key_env",
    "emitter.base_url",
    "emitter.api_key_env",
    "summarizer.base_url",
    "summarizer.api_key_env",
];

/// What a role keeps that belongs to the provider it is on: dropped when it moves to another.
const ROLE_PROVIDER_KEYS: &[&str] = &[
    "base_url",
    "api_key_env",
    "reasoning",
    "max_tokens",
    "sampling",
    "thinking",
];

/// One bot's config: Shared's table (`config.toml` as parsed), the account rule, the entry's
/// overlay tables laid over it key by key (a table merges; any other value, a list included,
/// replaces), parsed as [`AppConfig`] with the same types and defaults, then the entry's own keys
/// (persona, flow, `rest_flow`, modules, `model`).
///
/// **The account rule** (page plan 3c). A bot that sets an account key (`llm.provider`,
/// `llm.base_url`, `llm.api_key_env`, a role's `base_url` or `api_key_env`) has its own account:
/// when its provider or endpoint differs from Shared's resolved emitter, Shared's provider,
/// `[llm]` endpoint and key, and its roles' endpoints, keys, models and shapes are dropped, as
/// `NS_PROVIDER` does: the bot then needs its `model` or the preset's default. A bot that sets
/// only its key keeps Shared's provider, model, shape and role endpoints: a role on the emitter's
/// endpoint takes the bot's key, a role on an endpoint of its own keeps the key Shared resolves
/// for it (review M3). A `provider:`
/// prefix on the bot's `model` naming another provider than its emitter's drops what Shared's
/// emitter (and a summarizer that follows it) keeps for the old one; the bot's own keys stay.
///
/// Shared's `[llm]` is kept in `shared_llm` whenever the bot has its own `model` or `llm` keys.
/// Learned and ledger paths, the session prefix and the library are the caller's (`load_bots`).
///
/// Refused, as [`BotError::Bot`] naming the bot and the key: a key outside [`BOT_OVERRIDES`]; a
/// value of the wrong type; settings that do not resolve where Shared's do; a named
/// `llm.api_key_env` that another variable would beat (a role Shared puts on an endpoint of its
/// own, kept with its key, is exempt).
pub fn bot_app(
    base: &toml::Table,
    entry: &crate::config::BotSection,
) -> Result<AppConfig, BotError> {
    let fail = |detail: String| BotError::Bot {
        bot: entry.id.clone(),
        detail,
    };
    let overlays = overlays(entry);
    for (section, over) in &overlays {
        check_overlay(section, over).map_err(fail)?;
    }
    let shared = app_of(base.clone()).map_err(BotError::Base)?;
    let model = entry
        .model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    let own_llm = entry.llm.as_ref().filter(|t| !t.is_empty());
    let mut table = base.clone();
    if let Some(own) = own_llm {
        account_rule(&mut table, &shared.llm, own);
    }
    if let Some(model) = model {
        model_rule(&mut table, own_llm, model);
    }
    for (section, over) in &overlays {
        match table.get_mut(*section) {
            Some(toml::Value::Table(t)) => lay_over(t, over),
            _ => {
                table.insert(section.to_string(), toml::Value::Table((*over).clone()));
            }
        }
    }
    let mut app = app_of(table).map_err(fail)?;
    if let Some(name) = &entry.persona {
        app.library.persona = Some(name.clone());
    }
    if let Some(text) = own_persona_text(entry) {
        app.persona.text = text.to_string();
    }
    if let Some(flow) = &entry.flow {
        app.library.flow = Some(flow.clone());
    }
    if let Some(rest) = &entry.rest_flow {
        app.library.rest_flow = Some(rest.clone());
    }
    if let Some(modules) = &entry.modules {
        app.library.modules = modules.clone();
    }
    if let Some(model) = model {
        app.llm.emitter.model = Some(model.to_string());
    }
    if model.is_some() || own_llm.is_some() {
        app.shared_llm = Some(shared.llm.clone());
    }
    if model.is_some() || !overlays.is_empty() {
        check_bot_resolves(&app, &shared, own_llm).map_err(fail)?;
    }
    Ok(app)
}

/// The entry's `persona_text`, when it holds any: a blank one is no text, as a blank
/// `[persona] text` is.
fn own_persona_text(entry: &crate::config::BotSection) -> Option<&str> {
    entry
        .persona_text
        .as_deref()
        .filter(|t| !t.trim().is_empty())
}

/// The entry's non-empty overlay tables, by the section each lays over.
fn overlays(entry: &crate::config::BotSection) -> Vec<(&'static str, &toml::Table)> {
    [
        ("llm", &entry.llm),
        ("engine", &entry.engine),
        ("memory", &entry.memory),
        ("evolution", &entry.evolution),
        ("router", &entry.router),
        ("chat", &entry.chat),
        ("templates", &entry.templates),
    ]
    .into_iter()
    .filter_map(|(section, over)| {
        over.as_ref()
            .filter(|t| !t.is_empty())
            .map(|t| (section, t))
    })
    .collect()
}

/// A table as `config.toml` would parse, with the parser's message (and the key's path) on error.
fn app_of(table: toml::Table) -> Result<AppConfig, String> {
    toml::Value::Table(table)
        .try_into()
        .map_err(|e: toml::de::Error| e.to_string().trim().replace('\n', " "))
}

/// `over` laid over `base`: a table merges key by key, any other value replaces.
fn lay_over(base: &mut toml::Table, over: &toml::Table) {
    for (key, value) in over {
        match (base.get_mut(key), value) {
            (Some(toml::Value::Table(inner)), toml::Value::Table(more)) => lay_over(inner, more),
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

/// The value at a dotted path of a table.
pub(crate) fn at_path<'a>(table: &'a toml::Table, path: &str) -> Option<&'a toml::Value> {
    let mut segments = path.split('.');
    let mut here = table.get(segments.next()?)?;
    for segment in segments {
        here = here.as_table()?.get(segment)?;
    }
    Some(here)
}

/// A base URL as `for_base_url` compares it.
pub(crate) fn endpoint(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// The account rule of [`bot_app`], on Shared's table before the bot's `llm` is laid over it.
fn account_rule(table: &mut toml::Table, shared: &crate::config::LlmConfig, own: &toml::Table) {
    if !ACCOUNT_KEYS.iter().any(|k| at_path(own, k).is_some()) {
        return;
    }
    let shared_url = shared
        .role(crate::config::Role::Emitter)
        .ok()
        .map(|t| endpoint(t.base_url_or_default()));
    let shared_provider = shared_url
        .as_deref()
        .and_then(nsllm::provider::for_base_url)
        .map(|p| p.name);
    let provider_differs = at_path(own, "provider")
        .and_then(toml::Value::as_str)
        .is_some_and(|name| match nsllm::provider::find(name) {
            Some(p) => Some(p.name) != shared_provider,
            None => true,
        });
    let endpoint_differs = ["base_url", "emitter.base_url"].iter().any(|path| {
        at_path(own, path)
            .and_then(toml::Value::as_str)
            .is_some_and(|url| Some(endpoint(url)) != shared_url)
    });
    let Some(toml::Value::Table(llm)) = table.get_mut("llm") else {
        return;
    };
    let differs = provider_differs || endpoint_differs;
    if differs {
        for key in ["provider", "base_url", "api_key_env"] {
            llm.remove(key);
        }
    }
    for role in [
        crate::config::Role::Emitter,
        crate::config::Role::Summarizer,
    ] {
        // On the same account, a role Shared puts on an endpoint of its own keeps that endpoint
        // and the key Shared resolves for it: the bot's key was pasted for the emitter's provider.
        // Not a role whose endpoint the bot sets itself: that key is for Shared's host only.
        let moved = at_path(own, &format!("{}.base_url", role.as_str())).is_some();
        let own_endpoint = if differs || moved {
            None
        } else {
            shared
                .role(role)
                .ok()
                .filter(|t| Some(endpoint(t.base_url_or_default())) != shared_url)
        };
        if let Some(target) = own_endpoint {
            let section = llm
                .entry(role.as_str())
                .or_insert_with(|| toml::Value::Table(toml::Table::new()));
            if let toml::Value::Table(section) = section {
                let url = target.base_url_or_default().to_string();
                section.insert("base_url".to_string(), toml::Value::String(url));
                section.insert(
                    "api_key_env".to_string(),
                    toml::Value::String(target.api_key_env),
                );
            }
        } else if let Some(toml::Value::Table(section)) = llm.get_mut(role.as_str()) {
            if differs {
                section.remove("base_url");
            }
            section.remove("api_key_env");
            if differs {
                for key in ROLE_PROVIDER_KEYS.iter().chain(&["model"]) {
                    section.remove(*key);
                }
            }
        }
    }
    if differs {
        preset_key_rule(llm, own);
    }
}

/// A bot that spells out a known preset's endpoint (`llm.base_url` or `llm.emitter.base_url`)
/// and names neither a provider nor a key is on that preset: the role takes the preset's key,
/// never Shared's or the default (review M4). Only the key is set, not `provider`, so a
/// summarizer the endpoint does not reach is not moved onto the preset: with only
/// `llm.emitter.base_url` set, the account rule has removed Shared's `[llm]` provider and
/// `base_url`, and a summarizer that follows the emitter goes to the default endpoint on the
/// default key. Applied to Shared's table before the bot's own `llm` is laid over it.
fn preset_key_rule(llm: &mut toml::Table, own: &toml::Table) {
    let names = |path: &str| at_path(own, path).is_some();
    if names("provider") || names("api_key_env") || names("emitter.api_key_env") {
        return;
    }
    let preset_of = |path: &str| {
        at_path(own, path)
            .and_then(toml::Value::as_str)
            .and_then(|url| nsllm::provider::for_base_url(&endpoint(url)))
    };
    if let Some(preset) = preset_of("base_url") {
        llm.insert(
            "api_key_env".to_string(),
            toml::Value::String(preset.api_key_env.to_string()),
        );
    }
    if let Some(preset) = preset_of("emitter.base_url") {
        let section = llm
            .entry("emitter")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()));
        if let toml::Value::Table(section) = section {
            section.insert(
                "api_key_env".to_string(),
                toml::Value::String(preset.api_key_env.to_string()),
            );
        }
    }
}

/// The bot's `model` with a `provider:` prefix naming another provider than the emitter it
/// would otherwise be on: Shared's emitter, and a summarizer that follows it, lose what belongs to
/// the provider left behind (S5b). Read on Shared's table with the bot's own `llm` laid over it,
/// and applied to Shared's keys only, so the bot's own stay.
fn model_rule(table: &mut toml::Table, own: Option<&toml::Table>, model: &str) {
    let (Some(wanted), _) = nsllm::provider::split_model(model) else {
        return;
    };
    let mut merged = table
        .get("llm")
        .and_then(toml::Value::as_table)
        .cloned()
        .unwrap_or_default();
    if let Some(own) = own {
        lay_over(&mut merged, own);
    }
    // A merged `[llm]` that does not parse is reported by the parse that follows.
    let llm: crate::config::LlmConfig = toml::Value::Table(merged).try_into().unwrap_or_default();
    let current = llm
        .role(crate::config::Role::Emitter)
        .ok()
        .and_then(|t| nsllm::provider::for_base_url(t.base_url_or_default()));
    if matches!(current, Some(c) if c.name == wanted.name) {
        return;
    }
    let follows = llm.summarizer.model.is_none();
    let Some(toml::Value::Table(shared)) = table.get_mut("llm") else {
        return;
    };
    for role in ["emitter", "summarizer"] {
        if role == "summarizer" && !follows {
            continue;
        }
        if let Some(toml::Value::Table(section)) = shared.get_mut(role) {
            for key in ROLE_PROVIDER_KEYS {
                section.remove(*key);
            }
        }
    }
}

/// One overlay table's keys against [`BOT_OVERRIDES`], each refused key named with its path.
fn check_overlay(section: &str, over: &toml::Table) -> Result<(), String> {
    // Every id of `[templates]` is the bot's; the parse checks each is text.
    if section == "templates" {
        return Ok(());
    }
    let mut paths = Vec::new();
    leaves(section, over, &mut paths);
    for path in paths {
        if BOT_OVERRIDES.contains(&path.as_str()) {
            continue;
        }
        return Err(if path == "llm.emitter.model" {
            "`llm.emitter.model` is this bot's `model`: set that".to_string()
        } else if SHARED_ONLY.contains(&path.as_str()) {
            shared_only(&path)
        } else {
            format!("`{path}` is not a setting a bot can set for itself")
        });
    }
    Ok(())
}

/// The refusal of a key that is the process's.
fn shared_only(key: &str) -> String {
    format!("`{key}` is the process's, one for every bot: set it under Shared")
}

/// The dotted path of every value under `table` that is not itself a non-empty table.
fn leaves(prefix: &str, table: &toml::Table, out: &mut Vec<String>) {
    for (key, value) in table {
        let path = format!("{prefix}.{key}");
        match value {
            toml::Value::Table(inner) if !inner.is_empty() => leaves(&path, inner, out),
            _ => out.push(path),
        }
    }
}

/// Each `[[bots]]` entry's keys, read off the text before it is parsed, so a key a bot may not
/// carry is refused naming the bot (`deny_unknown_fields` would name the key alone).
fn check_entry_keys(table: &toml::Table) -> Result<(), BotError> {
    let Some(toml::Value::Array(entries)) = table.get("bots") else {
        return Ok(());
    };
    for entry in entries.iter().filter_map(toml::Value::as_table) {
        let bot = entry
            .get("id")
            .and_then(toml::Value::as_str)
            .unwrap_or_default()
            .to_string();
        for (key, value) in entry {
            if BOT_KEYS.contains(&key.as_str()) {
                continue;
            }
            let refused = match (overlay_section(key), value) {
                (Some(section), toml::Value::Table(over)) => check_overlay(section, over).err(),
                (Some(section), _) => Some(format!(
                    "`{section}` is a table of this bot's own settings ({section}.<key> = …)"
                )),
                (None, _) if PROCESS_SECTIONS.contains(&key.as_str()) => Some(shared_only(key)),
                (None, _) => Some(format!("`{key}` is not a key a bot entry takes")),
            };
            if let Some(detail) = refused {
                return Err(BotError::Bot { bot, detail });
            }
        }
    }
    Ok(())
}

/// `key` as one of the seven overlay sections, if it is one.
fn overlay_section(key: &str) -> Option<&'static str> {
    [
        "llm",
        "engine",
        "memory",
        "evolution",
        "router",
        "chat",
        "templates",
    ]
    .into_iter()
    .find(|s| *s == key)
}

/// A bot with its own settings: they resolve where Shared's do (a Shared config that does not
/// resolve is startup's to report, as before), and a key variable it names is the one its roles
/// use.
fn check_bot_resolves(
    app: &AppConfig,
    shared: &AppConfig,
    own_llm: Option<&toml::Table>,
) -> Result<(), String> {
    if shared.resolves().is_err() {
        return Ok(());
    }
    app.resolves()
        .map_err(|e| format!("its own settings over Shared's do not resolve: {e}"))?;
    let Some(own) = own_llm else {
        return Ok(());
    };
    let shared_emitter = shared
        .llm
        .role(crate::config::Role::Emitter)
        .ok()
        .map(|t| endpoint(t.base_url_or_default()));
    let shared_endpoints: Vec<(String, String)> = shared
        .llm
        .roles()
        .unwrap_or_default()
        .iter()
        .map(|t| (endpoint(t.base_url_or_default()), t.api_key_env.clone()))
        .collect();
    for target in app.llm.roles()? {
        let role = target.role.as_str();
        let role_path = format!("{role}.api_key_env");
        // A role Shared puts on an endpoint of its own, kept with its key by the account rule:
        // `llm.api_key_env` is not for it.
        let kept = shared.llm.role(target.role).ok().is_some_and(|s| {
            let url = endpoint(s.base_url_or_default());
            Some(&url) != shared_emitter.as_ref()
                && url == endpoint(target.base_url_or_default())
                && s.api_key_env == target.api_key_env
        });
        let paths: &[&str] = if kept {
            &[role_path.as_str()]
        } else {
            &[role_path.as_str(), "api_key_env"]
        };
        let named = paths.iter().find_map(|path| {
            at_path(own, path)
                .and_then(toml::Value::as_str)
                .map(|name| (path, name))
        });
        if let Some((path, name)) = named {
            if name != target.api_key_env {
                return Err(format!(
                    "`llm.{path}` names {name}, but its {role} would use {}: a `provider:` prefix \
                     on a model picks that provider's key. Set this bot's `model` without the \
                     prefix",
                    target.api_key_env
                ));
            }
            // `llm.api_key_env` is the bot's key for its emitter's host. A summarizer the bot put
            // on a host where Shared sends a key of its own, away from its own emitter, takes it
            // only when named for that role (G3).
            let url = endpoint(target.base_url_or_default());
            let own_emitter = app
                .llm
                .role(crate::config::Role::Emitter)
                .ok()
                .map(|t| endpoint(t.base_url_or_default()));
            let shared_s_own_host = shared_endpoints
                .iter()
                .any(|(at, key)| *at == url && *key != target.api_key_env);
            if *path == "api_key_env"
                && Some(&url) != own_emitter.as_ref()
                && Some(&url) != shared_emitter.as_ref()
                && shared_s_own_host
            {
                return Err(format!(
                    "its {role} is on {url}, where Shared's {role} sends a key of its own, and \
                     would send {name} there, the key this bot names for its emitter: name the \
                     {role}'s key itself, `llm.{role}.api_key_env`, or move the {role} off that \
                     host"
                ));
            }
        } else {
            check_own_endpoint_key(&target, &shared_endpoints)?;
        }
    }
    Ok(())
}

/// A role with no key the bot names, on an endpoint and key variable that are not one of Shared's
/// roles' `(endpoint, key variable)` pairs: its key must be the one that endpoint's preset
/// names, or the endpoint must need none (a local server). Otherwise it would send Shared's key,
/// or the default, to another host (review M4), or a key Shared uses on one host to another
/// (fix review 1).
fn check_own_endpoint_key(
    target: &crate::config::RoleTarget,
    shared_endpoints: &[(String, String)],
) -> Result<(), String> {
    let url = endpoint(target.base_url_or_default());
    let shared_pair = shared_endpoints
        .iter()
        .any(|(at, key)| *at == url && *key == target.api_key_env);
    if target.local || shared_pair {
        return Ok(());
    }
    let presets_key = nsllm::provider::for_base_url(&url)
        .is_some_and(|preset| preset.api_key_env == target.api_key_env);
    if presets_key {
        return Ok(());
    }
    let role = target.role.as_str();
    let field = match target.role {
        crate::config::Role::Emitter => "llm.api_key_env".to_string(),
        crate::config::Role::Summarizer => {
            format!("llm.api_key_env, or llm.{role}.api_key_env for the {role} alone")
        }
    };
    Err(format!(
        "its {role} is on {url} and would send {key} there, a key none of Shared's roles sends \
         to that endpoint and this bot does not name: set this bot's own key: {field}",
        key = target.api_key_env
    ))
}

/// Two configs on one endpoint and key variable with different `min_interval_ms`: one throttle
/// serves an endpoint and key, and the first one made would set the pace of both. Shared's own
/// roles count, as the judge and the store's encoder run on them.
fn check_intervals(shared: &crate::config::LlmConfig, set: &[BotConfig]) -> Result<(), BotError> {
    let mut paced: Vec<(String, String, u64, String)> = Vec::new();
    for target in shared.roles().unwrap_or_default() {
        paced.push((
            endpoint(target.base_url_or_default()),
            target.api_key_env.clone(),
            target.min_interval_ms,
            "Shared".to_string(),
        ));
    }
    for bot in set {
        for target in bot.app.llm.roles().unwrap_or_default() {
            let url = endpoint(target.base_url_or_default());
            if let Some((_, _, ms, whose)) = paced.iter().find(|(u, key, ms, _)| {
                *u == url && *key == target.api_key_env && *ms != target.min_interval_ms
            }) {
                return Err(BotError::Bot {
                    bot: bot.id.clone(),
                    detail: format!(
                        "its {} paces requests to {url} on {} every {} ms (min_interval_ms) and \
                         {whose} every {ms} ms: one throttle serves an endpoint and key, and the \
                         first one made would set both. Give it its own key (llm.api_key_env) or \
                         the same min_interval_ms",
                        target.role.as_str(),
                        target.api_key_env,
                        target.min_interval_ms,
                    ),
                });
            }
            paced.push((
                url,
                target.api_key_env.clone(),
                target.min_interval_ms,
                format!("bot {:?}", bot.id),
            ));
        }
    }
    Ok(())
}

/// The number of a config without `[[bots]]`: `[whatsapp] phone_number_id`, when it is set.
fn own_number(app: &AppConfig) -> Vec<String> {
    app.whatsapp
        .as_ref()
        .map(|w| w.phone_number_id.trim())
        .filter(|n| !n.is_empty())
        .map(|n| vec![n.to_string()])
        .unwrap_or_default()
}

/// With `[[bots]]`, every number is listed under the bot that answers it: none on `[whatsapp]`,
/// none without a `[whatsapp]` section to take the secrets from, and none claimed twice, since a
/// delivery for it could reach only one of them.
fn check_bot_numbers(base: &AppConfig, bots: &[crate::config::BotSection]) -> Result<(), BotError> {
    if base
        .whatsapp
        .as_ref()
        .is_some_and(|w| !w.phone_number_id.trim().is_empty())
    {
        return Err(BotError::Base(
            "[whatsapp] phone_number_id is set beside [[bots]]: list each number under the bot \
             that answers it, as whatsapp_numbers, and leave phone_number_id out"
                .to_string(),
        ));
    }
    let mut claimed: Vec<(&str, &str)> = Vec::new();
    for bot in bots {
        if !bot.whatsapp_numbers.is_empty() && base.whatsapp.is_none() {
            return Err(BotError::Bot {
                bot: bot.id.clone(),
                detail: "whatsapp_numbers needs a [whatsapp] section in config.toml, which holds \
                         the account's secrets"
                    .to_string(),
            });
        }
        for number in &bot.whatsapp_numbers {
            let number = number.trim();
            if number.is_empty() {
                return Err(BotError::Bot {
                    bot: bot.id.clone(),
                    detail: "whatsapp_numbers holds a blank number".to_string(),
                });
            }
            if let Some((_, first)) = claimed.iter().find(|(n, _)| *n == number) {
                return Err(BotError::Bot {
                    bot: bot.id.clone(),
                    detail: format!(
                        "WhatsApp number {number} is also claimed by bot {first:?}: a delivery \
                         for it could only be given to one of them"
                    ),
                });
            }
            claimed.push((number, &bot.id));
        }
    }
    if base.whatsapp.is_some() && claimed.is_empty() {
        return Err(unanswered_whatsapp());
    }
    Ok(())
}

/// A variable name as a key gives it: trimmed, and blank as none.
fn named(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

/// With `[[bots]]`, each bot names its own Telegram token: none on `[telegram]`, and no variable
/// named by two bots, since one Telegram bot would then answer as both (Telegram plan).
fn check_bot_telegram(
    base: &AppConfig,
    bots: &[crate::config::BotSection],
) -> Result<(), BotError> {
    if base
        .telegram
        .as_ref()
        .is_some_and(|t| !t.token_env.trim().is_empty())
    {
        return Err(BotError::Base(
            "[telegram] token_env is set beside [[bots]]: name each bot's token under the bot, \
             as telegram_token_env, and leave token_env out"
                .to_string(),
        ));
    }
    let mut named_by: Vec<(String, &str)> = Vec::new();
    for bot in bots {
        let Some(env) = named(bot.telegram_token_env.as_deref()) else {
            continue;
        };
        if let Some((_, first)) = named_by.iter().find(|(n, _)| *n == env) {
            return Err(BotError::Bot {
                bot: bot.id.clone(),
                detail: format!(
                    "telegram_token_env {env} is also named by bot {first:?}: one Telegram bot \
                     would answer as both"
                ),
            });
        }
        named_by.push((env, &bot.id));
    }
    Ok(())
}

/// A `[whatsapp]` section that no number uses: refused rather than opening
/// no webhook in silence, as a missing `phone_number_id` was before S3.
fn unanswered_whatsapp() -> BotError {
    BotError::WhatsAppWithoutNumber
}

/// A listed bot's learned and ledger files: `<stem>.<id>.<ext>` of `[evolution]`'s, so
/// `learned.toml` is `learned.sales.toml`. Derived even for one listed bot, so adding a second
/// does not move the first one's rules; ids are unique ignoring case and hold no `.`, so two bots
/// cannot land on one file.
pub fn bot_paths(e: &EvolutionSection, id: &str) -> (String, String) {
    (
        with_bot_id(&e.learned_path, id),
        with_bot_id(&e.ledger_path, id),
    )
}

/// `dir/name.ext` becomes `dir/name.<id>.ext`; a name with no extension gets `.<id>` appended.
fn with_bot_id(path: &str, id: &str) -> String {
    let name_start = path.rfind(['/', '\\']).map_or(0, |i| i + 1);
    match path[name_start..].rfind('.') {
        Some(dot) if dot > 0 => {
            let at = name_start + dot;
            format!("{}.{id}{}", &path[..at], &path[at..])
        }
        _ => format!("{path}.{id}"),
    }
}

/// DS-7: config.toml's `[datastore]`, read by `crates/datastore`'s own code
/// (plan Q12). `None` when the file has no such section. `index_prefix`
/// defaults to `local`. A failure names the bot `id`.
pub fn datastore_of(
    base: &str,
    id: &str,
) -> Result<Option<nsdatastore::DatastoreConfig>, BotError> {
    let fail = |detail: String| BotError::Datastore {
        bot: id.to_string(),
        detail,
    };
    let section_of = |text: &str, what: &str| -> Result<Option<toml::Value>, BotError> {
        let mut whole: toml::Table = toml::from_str(text)
            .map_err(|e: toml::de::Error| fail(format!("{what}: {}", e.message())))?;
        Ok(whole.remove("datastore"))
    };
    let Some(section) = section_of(base, "config")? else {
        return Ok(None);
    };
    let mut whole = toml::Table::new();
    whole.insert("datastore".to_string(), section);
    let text = toml::to_string(&whole).map_err(|e| fail(e.to_string()))?;
    nsdatastore::DatastoreConfig::from_text_if_present(&text).map_err(|e| fail(e.to_string()))
}

/// Turns the names in `[library]` into the things they name.
///
/// **The persona.** An inline value beats a reference, at the level that
/// asked for the reference: a bot that wrote its own `[persona] text`
/// gets it, and a base that wrote both gets its own too. The test is never
/// the *merged* text, because the merged text is usually the base's and
/// treating that as an override would mean a library persona could never
/// reach anybody at all.
///
/// **The modules.** A union, not a replacement. The components a bot
/// writes inline stay, and each named module adds its own; a module naming a
/// tool the bot already defines is left out rather than registered
/// twice, because assembly refuses two tools claiming one name and the
/// message would be about the harness rather than about the module.
/// `keep_inline_persona` is whether the level that decides the persona wrote its own text, which
/// then stays: the caller works it out, because only the caller knows which level that is.
fn resolve_library(
    app: &mut AppConfig,
    keep_inline_persona: bool,
    root: &Path,
    // S5c: a listed bot's own folder (`bots/<id>/`), searched for the named flow before `root`.
    own: Option<&Path>,
    id: &str,
) -> Result<(), BotError> {
    if let Some(name) = app.library.persona.clone() {
        if !valid_library_name(&name) {
            return Err(BotError::BadLibraryName {
                bot: id.to_string(),
                kind: "persona",
                name,
            });
        }
        let path = root.join(PERSONA_DIR).join(format!("{name}.md"));
        let prose = std::fs::read_to_string(&path).map_err(|_| BotError::MissingFromLibrary {
            bot: id.to_string(),
            kind: "persona",
            name: name.clone(),
            path: path.display().to_string(),
        })?;
        if !keep_inline_persona {
            app.persona.text = prose.trim().to_string();
        }
    }
    // Which module brought each tool, so a collision between two of them
    // can name both. Tools the bot wrote inline are not in here: losing
    // to those is the documented rule, not a mistake.
    let mut brought_by: Vec<(String, String)> = Vec::new();
    for name in app.library.modules.clone() {
        if !valid_library_name(&name) {
            return Err(BotError::BadLibraryName {
                bot: id.to_string(),
                kind: "module",
                name,
            });
        }
        let path = root.join(MODULE_DIR).join(format!("{name}.toml"));
        let text = std::fs::read_to_string(&path).map_err(|_| BotError::MissingFromLibrary {
            bot: id.to_string(),
            kind: "module",
            name: name.clone(),
            path: path.display().to_string(),
        })?;
        let module: ModuleFile = toml::from_str(&text).map_err(|e| BotError::MalformedModule {
            bot: id.to_string(),
            name: name.clone(),
            path: path.display().to_string(),
            detail: e.to_string(),
        })?;
        if module.http_components.is_empty() {
            return Err(BotError::MalformedModule {
                bot: id.to_string(),
                name: name.clone(),
                path: path.display().to_string(),
                detail: "there are no [[http_component]] entries in it, so naming it \
                         registers nothing"
                    .to_string(),
            });
        }
        for component in module.http_components {
            if let Some((_, first)) = brought_by.iter().find(|(tool, _)| tool == &component.name) {
                return Err(BotError::ModuleToolClash {
                    bot: id.to_string(),
                    tool: component.name.clone(),
                    a: first.clone(),
                    b: name.clone(),
                });
            }
            brought_by.push((component.name.clone(), name.clone()));
            // A tool the bot defines for itself stays its own: the
            // module adds what is missing rather than replacing what is
            // there, and assembly would refuse the pair anyway.
            if !app.http_components.iter().any(|c| c.name == component.name) {
                app.http_components.push(component);
            }
        }
    }
    if let Some(name) = app.library.flow.clone() {
        if !valid_library_name(&name) {
            return Err(BotError::BadLibraryName {
                bot: id.to_string(),
                kind: "flow",
                name,
            });
        }
        // S5c: the bot's own folder first. A flow there that does not load is refused, not
        // replaced by the shared one of that name; one that is not there is read from `root`.
        let own_flow = match own {
            Some(own) => crate::flowlib::load(own, &name, None),
            None => Ok(None),
        };
        let found = match own_flow {
            Ok(None) => crate::flowlib::load(root, &name, None),
            other => other,
        };
        let flow = match found {
            Err(detail) => {
                return Err(BotError::MalformedFlow {
                    bot: id.to_string(),
                    name,
                    detail,
                })
            }
            Ok(None) => {
                return Err(BotError::MissingFromLibrary {
                    bot: id.to_string(),
                    kind: "flow",
                    path: crate::flowlib::flow_dir(root, &name).display().to_string(),
                    name,
                })
            }
            Ok(Some(flow)) => flow,
        };
        // S5c (owner, 7 Dec): a switched-off flow is kept, never run, even when it is the one
        // named. The bot starts on no flow; the admin's flow list warns.
        if flow.disabled {
            return Ok(());
        }
        app.resolved_flow = Some(validated(flow, id, name)?);
    }
    Ok(())
}

/// The flow, or the bot refused with every error `validate` finds in it.
fn validated(
    flow: nscore::flow::FlowDef,
    bot: &str,
    name: String,
) -> Result<nscore::flow::FlowDef, BotError> {
    let errors = flow.validate();
    if errors.is_empty() {
        return Ok(flow);
    }
    let detail = errors
        .iter()
        .map(|e| e.to_string())
        .collect::<Vec<_>>()
        .join("; ");
    Err(BotError::MalformedFlow {
        bot: bot.to_string(),
        name,
        detail,
    })
}

/// Whether this text is a module file, and how many components it holds.
///
/// The settings page writes library files, and a module that does not parse
/// would be refused at the next start rather than at the save — which is the
/// failure mode the whole "every save must load" rule exists to prevent.
pub fn check_module(text: &str) -> Result<usize, String> {
    let module: ModuleFile = toml::from_str(text).map_err(|e| e.to_string())?;
    if module.http_components.is_empty() {
        return Err(
            "there are no [[http_component]] entries in it, so naming it would register \
             nothing"
                .to_string(),
        );
    }
    Ok(module.http_components.len())
}

/// Whether this text writes a persona of its own (`[persona] text`), as opposed to leaving it
/// to the default. Read off the text itself for the reason in [`resolve_library`].
fn writes_its_own_persona(text: &str) -> bool {
    reads(text, "persona", "text")
        .and_then(|v| v.as_str().map(|t| !t.trim().is_empty()))
        .unwrap_or(false)
}

fn reads(text: &str, table: &str, key: &str) -> Option<toml::Value> {
    toml::from_str::<toml::Value>(text)
        .ok()?
        .get(table)?
        .get(key)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
        [persona]
        text = "the shared persona"
        [store]
        path = "ns.sqlite"
        [memory]
        window_turns = 7
        [llm]
        base_url = "https://shared.example"
    "#;

    /// `base` with one `[[bots]]` entry per `(id, the entry's other lines)`.
    fn with_bots(base: &str, bots: &[(&str, &str)]) -> String {
        let mut text = base.to_string();
        for (id, rest) in bots {
            text.push_str(&format!("\n[[bots]]\nid = \"{id}\"\n{rest}\n"));
        }
        text
    }

    /// Put a file in the shared library beside `config.toml`.
    fn library(root: &Path, kind: &str, name: &str, text: &str) {
        let dir = root.join(kind);
        std::fs::create_dir_all(&dir).expect("library dir");
        let extension = if kind == PERSONA_DIR { "md" } else { "toml" };
        std::fs::write(dir.join(format!("{name}.{extension}")), text).expect("library file");
    }

    fn a_component(tool: &str, description: &str) -> String {
        format!(
            "[[http_component]]\nname = \"{tool}\"\n\
             description = \"{description}\"\n\
             url = \"https://example.test/{tool}\"\n\
             side_effect = \"Pure\"\n\
             args_schema = {{ type = \"object\" }}\n"
        )
    }

    fn a_module(tool: &str) -> String {
        a_component(tool, "from the library")
    }

    /// T3.2 and D5. Two bots name one persona and get the same words;
    /// the one that wrote its own gets its own, and the reference is simply
    /// not used.
    #[test]
    fn a_bot_can_use_a_shared_persona_and_override_it() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(
            BASE,
            &[
                ("acme", "persona = \"support-brief\""),
                (
                    "beta",
                    "persona = \"support-brief\"\npersona_text = \"beta says it its own way\"",
                ),
            ],
        );
        library(
            root.path(),
            PERSONA_DIR,
            "support-brief",
            "Answer in two sentences.\n",
        );
        let set = load_bots(&config, root.path()).expect("the set loads");

        let acme = set.iter().find(|t| t.id == "acme").expect("acme");
        assert_eq!(acme.app.persona.text, "Answer in two sentences.");
        let beta = set.iter().find(|t| t.id == "beta").expect("beta");
        assert_eq!(
            beta.app.persona.text, "beta says it its own way",
            "an inline persona beats the reference"
        );
    }

    /// A flow with the given required roles and no roles filled in.
    fn a_flow(version: u32, required_roles: &[&str]) -> nscore::flow::FlowDef {
        serde_json::from_value(serde_json::json!({
            "id": "trip", "version": version, "roles": {},
            "required_roles": required_roles, "actions": [], "fast_path": [],
            "reply_template": null
        }))
        .expect("test flow")
    }

    fn with_flow(name: &str) -> String {
        format!("{BASE}\n[library]\nflow = \"{name}\"\n")
    }

    /// Chunk 5. `[library] flow` names the newest version and it reaches the config.
    #[test]
    fn a_bot_flow_is_loaded_into_its_config() {
        let root = tempfile::tempdir().expect("tempdir");
        crate::flowlib::put(root.path(), &a_flow(1, &[])).expect("v1");
        crate::flowlib::put(root.path(), &a_flow(2, &[])).expect("v2");
        let set = load_bots(&with_flow("trip"), root.path())
            .expect("the base loads")
            .remove(0);
        let flow = set.app.resolved_flow.expect("the flow is resolved");
        assert_eq!(flow.version, 2, "the newest version runs");
    }

    /// Chunk 5. A flow named but not on disk stops the bot, as a missing persona does.
    #[test]
    fn a_missing_flow_stops_the_bot() {
        let root = tempfile::tempdir().expect("tempdir");
        let err = load_bots(&with_flow("nope"), root.path())
            .err()
            .expect("a missing flow is refused");
        assert!(
            matches!(err, BotError::MissingFromLibrary { kind: "flow", .. }),
            "got {err}"
        );
    }

    /// Chunk 5. A flow that fails `validate` stops the bot and the detail names the problem.
    #[test]
    fn an_invalid_flow_stops_the_bot_with_its_errors() {
        let root = tempfile::tempdir().expect("tempdir");
        crate::flowlib::put(root.path(), &a_flow(1, &["ghost"])).expect("v1");
        let err = load_bots(&with_flow("trip"), root.path())
            .err()
            .expect("an invalid flow is refused");
        match err {
            BotError::MalformedFlow { detail, .. } => {
                assert!(detail.contains("ghost"), "detail was {detail:?}")
            }
            other => panic!("expected MalformedFlow, got {other}"),
        }
    }

    /// Chunk 5. A bot that names no flow has none.
    #[test]
    fn no_flow_named_means_none() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = load_bots(BASE, root.path())
            .expect("the base loads")
            .remove(0);
        assert!(set.app.resolved_flow.is_none());
    }

    /// A flow named `id`, with no roles, for the bot-folder tests.
    fn named_flow(id: &str, version: u32) -> nscore::flow::FlowDef {
        serde_json::from_value(serde_json::json!({
            "id": id, "version": version, "roles": {}, "required_roles": [],
            "actions": [], "fast_path": [], "reply_template": null
        }))
        .expect("test flow")
    }

    /// S5c: two bots, `acme` naming `orders` and `beta` naming nothing; `files` is written first.
    fn two_bots(files: impl FnOnce(&Path)) -> (tempfile::TempDir, Vec<BotConfig>) {
        let root = tempfile::tempdir().expect("tempdir");
        files(root.path());
        let text =
            format!("{BASE}[[bots]]\nid = \"acme\"\nflow = \"orders\"\n[[bots]]\nid = \"beta\"\n");
        let bots = load_bots(&text, root.path()).expect("loads");
        (root, bots)
    }

    /// S5c: a bot's named flow is found in `bots/<id>/flows/`, newest version, and another bot's
    /// folder is not read for it.
    #[test]
    fn a_bot_s_flow_is_found_in_its_own_folder() {
        let (_root, set) = two_bots(|root| {
            let acme = bot_flow_root(root, "acme");
            crate::flowlib::put(&acme, &named_flow("orders", 1)).expect("v1");
            crate::flowlib::put(&acme, &named_flow("orders", 2)).expect("v2");
        });
        let flow_of = |id: &str| {
            set.iter()
                .find(|t| t.id == id)
                .and_then(|t| t.app.resolved_flow.clone())
        };
        let flow = flow_of("acme").expect("acme runs its flow");
        assert_eq!((flow.id.as_str(), flow.version), ("orders", 2));
        assert!(
            flow_of("beta").is_none(),
            "another bot's folder is not beta's"
        );
    }

    /// S5c: a flow in the bot's folder beats the shared one of that name.
    #[test]
    fn a_bot_s_own_flow_beats_the_shared_one_of_that_name() {
        let (_root, set) = two_bots(|root| {
            crate::flowlib::put(root, &named_flow("orders", 5)).expect("shared");
            crate::flowlib::put(&bot_flow_root(root, "acme"), &named_flow("orders", 1))
                .expect("own");
        });
        let flow = set[0].app.resolved_flow.clone().expect("a flow");
        assert_eq!(flow.version, 1, "the bot's own, not the shared v5");
    }

    /// S5c: a named flow that is not in the bot's folder is read from the shared library.
    #[test]
    fn a_flow_not_in_the_bot_s_folder_is_read_from_the_library() {
        let (_root, set) = two_bots(|root| {
            crate::flowlib::put(root, &named_flow("orders", 3)).expect("shared");
            crate::flowlib::put(&bot_flow_root(root, "acme"), &named_flow("other", 1))
                .expect("own, another name");
        });
        let flow = set[0].app.resolved_flow.clone().expect("a flow");
        assert_eq!((flow.id.as_str(), flow.version), ("orders", 3));
    }

    /// S5c: a flow in the bot's folder that does not load refuses the bot by name; the shared
    /// one of that name does not silently stand in.
    #[test]
    fn a_broken_flow_in_the_bot_s_folder_is_refused_not_skipped() {
        let root = tempfile::tempdir().expect("tempdir");
        crate::flowlib::put(root.path(), &named_flow("orders", 1)).expect("shared");
        let own = crate::flowlib::flow_dir(&bot_flow_root(root.path(), "acme"), "orders");
        std::fs::create_dir_all(&own).expect("own dir");
        std::fs::write(own.join("1.json"), "{ not json").expect("broken");
        let text = format!("{BASE}[[bots]]\nid = \"acme\"\nflow = \"orders\"\n");
        let err = load_bots(&text, root.path())
            .err()
            .map(|e| e.to_string())
            .expect("refused");
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("orders"), "{err}");
    }

    /// S5c: flows in a bot's folder that its `flow` does not name change nothing, and a folder
    /// never stops startup.
    #[test]
    fn flows_a_bot_does_not_name_change_nothing() {
        let (_root, set) = two_bots(|root| {
            crate::flowlib::put(root, &named_flow("orders", 1)).expect("shared");
            let beta = bot_flow_root(root, "beta");
            crate::flowlib::put(&beta, &named_flow("a", 1)).expect("a");
            crate::flowlib::put(&beta, &named_flow("b", 1)).expect("b");
            let broken = crate::flowlib::flow_dir(&beta, "c");
            std::fs::create_dir_all(&broken).expect("dir");
            std::fs::write(broken.join("1.json"), "{ not json").expect("broken");
        });
        assert!(set[1].app.resolved_flow.is_none(), "beta names no flow");
        assert_eq!(
            set[0].app.resolved_flow.as_ref().map(|f| f.version),
            Some(1)
        );
    }

    /// S5c: with no `[[bots]]`, the one bot `local` reads `[library] flow` from the shared
    /// library only, even when `bots/local/flows/` holds one of that name.
    #[test]
    fn the_implicit_bot_reads_no_own_folder() {
        let root = tempfile::tempdir().expect("tempdir");
        crate::flowlib::put(root.path(), &named_flow("orders", 4)).expect("shared");
        crate::flowlib::put(
            &bot_flow_root(root.path(), crate::DEFAULT_BOT),
            &named_flow("orders", 1),
        )
        .expect("own");
        let text = format!("{BASE}[library]\nflow = \"orders\"\n");
        let bots = load_bots(&text, root.path()).expect("loads");
        let flow = bots[0].app.resolved_flow.clone().expect("a flow");
        assert_eq!(flow.version, 4);
    }

    /// S5c (owner, 7 Dec): a switched-off flow is never run, even when the bot names it; the bot
    /// still starts, on no flow.
    #[test]
    fn a_switched_off_default_flow_is_not_run_and_the_bot_starts() {
        let (_root, set) = two_bots(|root| {
            let mut off = named_flow("orders", 1);
            off.disabled = true;
            crate::flowlib::put(&bot_flow_root(root, "acme"), &off).expect("own, off");
        });
        assert!(set[0].app.resolved_flow.is_none());
    }

    /// D5. Modules add; they do not replace. A bot keeps the components
    /// it wrote and gains the ones it named.
    #[test]
    fn modules_from_the_library_and_config_toml_are_one_set() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(
            &format!(
                "{BASE}{}",
                a_component("its_own", "written into config.toml")
            ),
            &[("acme", "modules = [\"orders\", \"stock\"]")],
        );
        library(root.path(), MODULE_DIR, "orders", &a_module("place_order"));
        library(root.path(), MODULE_DIR, "stock", &a_module("check_stock"));
        let set = load_bots(&config, root.path()).expect("the set loads");

        let mut names: Vec<&str> = set[0]
            .app
            .http_components
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        names.sort();
        assert_eq!(names, ["check_stock", "its_own", "place_order"]);
    }

    /// A module that names a tool the bot already defines does not
    /// register it twice — assembly refuses two tools on one name, and the
    /// message would be about the harness rather than about the module.
    #[test]
    fn a_module_does_not_shadow_a_tool_the_bot_already_has() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(
            &format!("{BASE}{}", a_component("place_order", "the bot's own")),
            &[("acme", "modules = [\"orders\"]")],
        );
        library(root.path(), MODULE_DIR, "orders", &a_module("place_order"));
        let set = load_bots(&config, root.path()).expect("the set loads");

        assert_eq!(set[0].app.http_components.len(), 1);
        assert_eq!(set[0].app.http_components[0].description, "the bot's own");
    }

    /// H5. A named persona that is not there is refused at load, with the
    /// file it should have been — not started in the base's voice.
    #[test]
    fn a_missing_persona_is_refused_naming_the_file() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(BASE, &[("acme", "persona = \"not-written-yet\"")]);
        let said = match load_bots(&config, root.path()) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a persona that is not there must be refused"),
        };
        assert!(said.contains("acme"), "{said}");
        assert!(said.contains("not-written-yet"), "{said}");
        assert!(said.contains("not-written-yet.md"), "{said}");
        assert!(said.contains("personas"), "{said}");
    }

    /// The same for a module, and for one that is there and is not a set of
    /// components.
    #[test]
    fn a_missing_or_broken_module_is_refused_naming_the_file() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(BASE, &[("acme", "modules = [\"orders\"]")]);
        let absent = match load_bots(&config, root.path()) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a module that is not there must be refused"),
        };
        assert!(absent.contains("orders.toml"), "{absent}");

        library(root.path(), MODULE_DIR, "orders", "this is not toml [[[");
        let said = match load_bots(&config, root.path()) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a module that does not parse must be refused"),
        };
        assert!(said.contains("orders"), "{said}");
        assert!(said.contains("acme"), "{said}");
    }

    /// The `[library]` value is a file name, which makes it the one field
    /// where an accepted key can still carry a path. A name that walked out
    /// of `personas/` would put a file from anywhere on the box into every
    /// prompt the bot sends — and hand it back to whoever chats with it.
    #[test]
    fn a_library_name_that_would_leave_the_directory_is_refused_at_load() {
        let secret = tempfile::tempdir().expect("tempdir");
        std::fs::write(secret.path().join("private.md"), "the private notes").expect("file");

        for name in ["../../private", "..\\..\\private", "a/b", "a:b", ""] {
            let root = tempfile::tempdir().expect("tempdir");
            let config = with_bots(
                BASE,
                &[("acme", &format!("persona = {}", toml_string(name)))],
            );
            let said = match load_bots(&config, root.path()) {
                Err(e) => e.to_string(),
                Ok(set) => panic!(
                    "{name:?} was accepted; persona became {:?}",
                    set[0].app.persona.text
                ),
            };
            assert!(said.contains("not usable"), "{name:?}: {said}");
        }
    }

    fn toml_string(s: &str) -> String {
        format!("\"{}\"", s.replace('\\', "\\\\"))
    }

    /// Two modules defining one tool: one would silently win, and the
    /// operator who just added the second would see a tool still calling
    /// the first one's endpoint.
    #[test]
    fn two_modules_defining_one_tool_are_refused_naming_both() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(BASE, &[("acme", "modules = [\"orders\", \"orders_v2\"]")]);
        library(root.path(), MODULE_DIR, "orders", &a_module("place_order"));
        library(
            root.path(),
            MODULE_DIR,
            "orders_v2",
            &a_module("place_order"),
        );

        let said = match load_bots(&config, root.path()) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("two modules on one tool name must be refused"),
        };
        assert!(said.contains("orders"), "{said}");
        assert!(said.contains("orders_v2"), "{said}");
        assert!(said.contains("place_order"), "{said}");
    }

    /// A module that parses and registers nothing is the silent version of
    /// a missing module: the bot simply does not have the tools it was
    /// sold, and nothing says so.
    #[test]
    fn a_module_that_registers_nothing_is_refused() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(BASE, &[("acme", "modules = [\"orders\"]")]);
        // The plural is a real typo and would otherwise parse as nothing.
        library(
            root.path(),
            MODULE_DIR,
            "orders",
            "[[http_components]]\nname = \"place_order\"\n",
        );
        let said = match load_bots(&config, root.path()) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a module registering nothing must be refused"),
        };
        assert!(said.contains("orders"), "{said}");
    }

    /// The CLI and every one-shot subcommand take the no-`[[bots]]` path.
    /// A deployment that names a shared persona there means it, and the
    /// reference is resolved and refused exactly as it would be for a
    /// bot — skipping it because no `[[bots]]` were listed would be
    /// the silent failure with nobody to blame it on.
    #[test]
    fn a_deployment_with_no_bots_listed_still_gets_its_library() {
        let root = tempfile::tempdir().expect("tempdir");
        library(root.path(), PERSONA_DIR, "house", "The house voice.\n");
        let set =
            load_bots("[library]\npersona = \"house\"\n", root.path()).expect("the set loads");
        assert_eq!(set[0].app.persona.text, "The house voice.");

        let said = match load_bots("[library]\npersona = \"absent\"\n", root.path()) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a persona that is not there must be refused"),
        };
        assert!(said.contains("absent.md"), "{said}");
    }

    /// The override rule applies at the level that asked for the
    /// reference. A base that names a persona *and* writes its own text
    /// gets its own; a bot that inherits that reference and writes
    /// nothing gets the library's.
    #[test]
    fn an_inline_persona_beats_the_reference_at_the_level_that_made_it() {
        let root = tempfile::tempdir().expect("tempdir");
        library(root.path(), PERSONA_DIR, "house", "The library voice.\n");

        let both = &with_bots(
            "[library]\npersona = \"house\"\n[persona]\ntext = \"the base's own\"\n",
            &[("acme", "")],
        );
        let set = load_bots(both, root.path()).expect("loads");
        assert_eq!(
            set[0].app.persona.text, "the base's own",
            "the base wrote both, so its own text stands"
        );

        let reference_only = &with_bots("[library]\npersona = \"house\"\n", &[("acme", "")]);
        let set = load_bots(reference_only, root.path()).expect("loads");
        assert_eq!(set[0].app.persona.text, "The library voice.");
    }

    /// T4.3. Groups are expressed and inert. The loader carries them and
    /// nothing downstream narrows anything by them — a bot with a group
    /// naming one module still has every tool it had, because the
    /// enforcement seam is a filter over the registered tool set inside the
    /// turn loop, and it does not exist yet.
    #[test]
    fn groups_are_stored_and_change_nothing_about_the_tools() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(
            &format!(
                "{BASE}[groups]\nagents = [\"orders\"]\nreadonly = []\n{}",
                a_component("its_own", "written into config.toml")
            ),
            &[("acme", "modules = [\"orders\"]")],
        );
        library(root.path(), MODULE_DIR, "orders", &a_module("place_order"));
        let set = load_bots(&config, root.path()).expect("the set loads");

        assert_eq!(set[0].app.groups["agents"], vec!["orders"]);
        assert!(set[0].app.groups["readonly"].is_empty());
        // Both tools are still registered: the group narrowed nothing.
        let mut names: Vec<&str> = set[0]
            .app
            .http_components
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        names.sort();
        assert_eq!(names, ["its_own", "place_order"]);
    }

    /// The CLI invariant: no `[[bots]]` is one bot called
    /// `local`, the base config alone, every default today's.
    #[test]
    fn no_bots_listed_means_one_bot_with_todays_defaults() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = load_bots(BASE, root.path()).expect("the base config alone");
        assert_eq!(set.len(), 1);
        assert_eq!(set[0].id, "local");
        assert_eq!(set[0].app.persona.text, "the shared persona");
        assert_eq!(set[0].app.store.path, "ns.sqlite");
        // And the keys nobody set are the defaults the CLI has always had.
        let default = AppConfig::parse("").expect("the empty config");
        assert_eq!(
            set[0].app.engine.max_iterations,
            default.engine.max_iterations
        );
        assert_eq!(
            set[0].app.memory.facts_in_context,
            default.memory.facts_in_context
        );
        assert_eq!(set[0].app.serve.listen, default.serve.listen);
    }

    // ---- DS-7: [datastore], read through crates/datastore ----

    const DATASTORE: &str = r#"
        [datastore]
        url = "http://127.0.0.1:7700"
        [datastore.source]
        kind = "prestashop"
        url = "https://www.shop.example"
        key_env = "NS_PRESTASHOP_KEY"
        currency = "CZK"
        page_url = "https://www.shop.example"
    "#;

    const LIVE_STOCK: &str = r#"
        [datastore.live_stock]
        kind = "prestashop"
        url = "https://www.shop.example"
        key_env = "NS_PRESTASHOP_KEY"
    "#;

    #[test]
    fn a_datastore_section_in_config_toml_is_read_with_local_as_its_prefix() {
        let root = tempfile::tempdir().expect("tempdir");
        let t = load_bots(&format!("{BASE}{DATASTORE}"), root.path())
            .expect("loads")
            .remove(0);
        let ds = t.app.datastore.expect("the section is read");
        assert_eq!(ds.url, "http://127.0.0.1:7700");
        assert_eq!(ds.key_env.as_str(), "NS_DATASTORE_KEY");
        assert_eq!(ds.index_prefix.as_str(), "local");
        // Every other section is the app's, untouched by the new one.
        assert_eq!(t.app.persona.text, "the shared persona");
    }

    #[test]
    fn no_datastore_section_means_no_catalogue() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(BASE, &[("acme", "persona_text = \"acme\"")]);
        let set = load_bots(&config, root.path()).expect("loads");
        assert!(set[0].app.datastore.is_none());
        let bare = tempfile::tempdir().expect("tempdir");
        let t = load_bots(BASE, bare.path()).expect("loads").remove(0);
        assert!(t.app.datastore.is_none());
    }

    #[test]
    fn the_parsed_live_stock_is_none_without_its_section() {
        let root = tempfile::tempdir().expect("tempdir");
        let off = load_bots(&format!("{BASE}{DATASTORE}"), root.path())
            .expect("loads")
            .remove(0);
        assert_eq!(off.app.datastore.expect("read").live_stock, None);
        let on = load_bots(&format!("{BASE}{DATASTORE}{LIVE_STOCK}"), root.path())
            .expect("loads")
            .remove(0);
        let live = on.app.datastore.expect("read").live_stock.expect("on");
        assert_eq!(live.kind, nsdatastore::SourceKind::PrestaShop);
        assert_eq!(live.url, "https://www.shop.example");
        assert_eq!(live.key_env.as_str(), "NS_PRESTASHOP_KEY");
    }

    #[test]
    fn a_datastore_section_that_does_not_check_stops_the_bot_by_name() {
        let bad = DATASTORE.replace("\"prestashop\"", "\"woocommerce\"");
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(&format!("{BASE}{bad}"), &[("acme", "")]);
        let err = load_bots(&config, root.path())
            .err()
            .map(|e| e.to_string())
            .expect("refused");
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("datastore.source.kind"), "{err}");
    }

    /// S3: a bot that leaves a field out takes config.toml's value; `modules` replaces the base's
    /// list; no `[[bots]]` is the one bot `local`, exactly as config.toml alone.
    #[test]
    fn a_bot_field_left_out_takes_config_toml_s_value() {
        let dir = tempfile::tempdir().expect("tempdir");
        library(dir.path(), MODULE_DIR, "shared", &a_module("shared_tool"));
        library(dir.path(), MODULE_DIR, "orders", &a_module("orders_tool"));
        let base = format!(
            "{BASE}[library]\nmodules = [\"shared\"]\n\
             [[bots]]\nid = \"sales\"\n\
             [[bots]]\nid = \"returns\"\nmodules = [\"orders\"]\n\
             [[bots]]\nid = \"bare\"\nmodules = []\n"
        );
        let bots = load_bots(&base, dir.path()).expect("loads");
        let ids: Vec<&str> = bots.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["sales", "returns", "bare"], "in the order listed");
        let tools = |b: &BotConfig| -> Vec<String> {
            b.app
                .http_components
                .iter()
                .map(|c| c.name.clone())
                .collect()
        };
        assert_eq!(bots[0].app.persona.text, "the shared persona");
        assert_eq!(bots[0].app.memory.window_turns, 7);
        assert_eq!(bots[0].app.store.path, "ns.sqlite");
        assert_eq!(tools(&bots[0]), ["shared_tool"]);
        assert_eq!(tools(&bots[1]), ["orders_tool"], "modules replaces");
        assert!(tools(&bots[2]).is_empty(), "[] means none");
        assert_eq!(bots[1].app.persona.text, "the shared persona");

        for text in [BASE.to_string(), format!("bots = []\n{BASE}")] {
            let one = load_bots(&text, dir.path()).expect("loads");
            assert_eq!(one.len(), 1);
            assert_eq!(one[0].id, crate::DEFAULT_BOT);
            assert_eq!(one[0].app.persona.text, "the shared persona");
            assert_eq!(one[0].app.store.path, "ns.sqlite");
        }
    }

    /// S3: a bot that sets either persona field decides its persona, and its `persona_text` beats
    /// its `persona`; a bot that sets neither gets the base rule (inline text beats a reference).
    #[test]
    fn a_bot_s_inline_persona_beats_its_library_persona() {
        let dir = tempfile::tempdir().expect("tempdir");
        library(dir.path(), PERSONA_DIR, "sales-voice", "The sales voice.\n");
        library(dir.path(), PERSONA_DIR, "house", "The house voice.\n");
        let base = format!(
            "{BASE}[library]\npersona = \"house\"\n\
             [[bots]]\nid = \"both\"\npersona = \"sales-voice\"\npersona_text = \"Inline wins.\"\n\
             [[bots]]\nid = \"named\"\npersona = \"sales-voice\"\n\
             [[bots]]\nid = \"inline\"\npersona_text = \"Only inline.\"\n\
             [[bots]]\nid = \"neither\"\n"
        );
        let bots = load_bots(&base, dir.path()).expect("loads");
        assert_eq!(bots[0].app.persona.text, "Inline wins.");
        assert_eq!(
            bots[1].app.persona.text, "The sales voice.",
            "the bot's reference beats the base's inline text"
        );
        assert_eq!(bots[2].app.persona.text, "Only inline.");
        assert_eq!(
            bots[3].app.persona.text, "the shared persona",
            "the base wrote its own text, so its reference is not used"
        );

        let missing = format!("{BASE}[[bots]]\nid = \"sales\"\npersona = \"nowhere\"\n");
        let err = load_bots(&missing, dir.path())
            .err()
            .map(|e| e.to_string())
            .expect("refused");
        assert!(
            err.contains("\"sales\"") && err.contains("nowhere"),
            "{err}"
        );
    }

    /// S3: a bot cannot carry a key it does not own, such as a shared section.
    #[test]
    fn an_unknown_bot_key_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (key, text) in [
            (
                "store",
                "[[bots]]\nid = \"sales\"\n[bots.store]\npath = \"x.sqlite\"\n",
            ),
            (
                "persona_txt",
                "[[bots]]\nid = \"sales\"\npersona_txt = \"a misspelt key\"\n",
            ),
        ] {
            let err = load_bots(&format!("{BASE}{text}"), dir.path())
                .err()
                .map(|e| e.to_string())
                .expect("refused");
            assert!(err.contains(key), "{key}: {err}");
        }
    }

    /// S3: `flow` and `rest_flow` left out take `[library]`'s; a bot's own replace them.
    #[test]
    fn a_bot_flow_left_out_takes_the_library_flow() {
        let dir = tempfile::tempdir().expect("tempdir");
        crate::flowlib::put(dir.path(), &named_flow("trip", 1)).expect("trip");
        crate::flowlib::put(dir.path(), &named_flow("returns", 1)).expect("returns");
        let base = format!(
            "{BASE}[library]\nflow = \"trip\"\nrest_flow = \"triage\"\n\
             [[bots]]\nid = \"sales\"\n\
             [[bots]]\nid = \"returns\"\nflow = \"returns\"\nrest_flow = \"calm\"\n"
        );
        let bots = load_bots(&base, dir.path()).expect("loads");
        let flow = |b: &BotConfig| b.app.resolved_flow.as_ref().map(|f| f.id.clone());
        assert_eq!(flow(&bots[0]).as_deref(), Some("trip"));
        assert_eq!(bots[0].app.library.rest_flow.as_deref(), Some("triage"));
        assert_eq!(flow(&bots[1]).as_deref(), Some("returns"));
        assert_eq!(bots[1].app.library.rest_flow.as_deref(), Some("calm"));

        let missing = format!("{BASE}[[bots]]\nid = \"sales\"\nflow = \"nowhere\"\n");
        let err = load_bots(&missing, dir.path())
            .err()
            .map(|e| e.to_string())
            .expect("refused");
        assert!(
            err.contains("\"sales\"") && err.contains("nowhere"),
            "{err}"
        );
    }

    #[test]
    fn bot_ids_equal_ignoring_case_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let text = format!("{BASE}[[bots]]\nid = \"Sales\"\n[[bots]]\nid = \"sales\"\n");
        let err = load_bots(&text, dir.path())
            .err()
            .map(|e| e.to_string())
            .expect("refused");
        assert!(
            err.contains("\"Sales\"") && err.contains("\"sales\""),
            "{err}"
        );
    }

    /// S3: with `[[bots]]`, a number belongs to the bot that lists it. One left on `[whatsapp]`
    /// is refused, as is a bot's number with no `[whatsapp]` to take the secrets from, and a
    /// number two bots claim (both named). Without `[[bots]]`, `phone_number_id` is `local`'s.
    #[test]
    fn a_number_on_config_toml_beside_bots_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wa = |number: &str| {
            format!(
                "[whatsapp]\n{number}access_token_env = \"T\"\napp_secret_env = \"S\"\n\
                 "
            )
        };
        let refused = |text: &str| {
            load_bots(text, dir.path())
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| panic!("accepted:\n{text}"))
        };

        let beside = format!(
            "{BASE}{}[[bots]]\nid = \"sales\"\n",
            wa("phone_number_id = \"1111\"\n")
        );
        let err = refused(&beside);
        assert!(err.contains("phone_number_id"), "{err}");

        let no_section = format!("{BASE}[[bots]]\nid = \"sales\"\nwhatsapp_numbers = [\"1111\"]\n");
        let err = refused(&no_section);
        assert!(err.contains("sales") && err.contains("[whatsapp]"), "{err}");

        let twice = format!(
            "{BASE}{}[[bots]]\nid = \"sales\"\nwhatsapp_numbers = [\"1111\"]\n\
             [[bots]]\nid = \"returns\"\nwhatsapp_numbers = [\"1111\"]\n",
            wa("")
        );
        let err = refused(&twice);
        assert!(
            err.contains("\"sales\"") && err.contains("\"returns\"") && err.contains("1111"),
            "{err}"
        );

        let listed = format!(
            "{BASE}{}[[bots]]\nid = \"sales\"\nwhatsapp_numbers = [\"1111\"]\n",
            wa("")
        );
        let set = load_bots(&listed, dir.path()).expect("a number under its bot");
        assert_eq!(set[0].whatsapp_numbers, ["1111"]);
        assert!(set[0].web, "web defaults to true");

        let implicit = format!("{BASE}{}", wa("phone_number_id = \"1111\"\n"));
        let set = load_bots(&implicit, dir.path()).expect("the implicit bot");
        assert_eq!(set[0].id, crate::DEFAULT_BOT);
        assert_eq!(set[0].whatsapp_numbers, ["1111"]);
    }

    /// Telegram plan T2: each bot names its own token variable, and `[http] public_url` and
    /// `[telegram] api_base` load; a blank name is no Telegram.
    #[test]
    fn each_bot_names_its_own_telegram_token() {
        let dir = tempfile::tempdir().expect("tempdir");
        let text = format!(
            "{BASE}[http]\npublic_url = \"https://bot.example.com\"\n\
             [telegram]\napi_base = \"https://telegram.test\"\n\
             [[bots]]\nid = \"sales\"\ntelegram_token_env = \" NS_TG_SALES \"\n\
             [[bots]]\nid = \"returns\"\ntelegram_token_env = \"\"\n\
             [[bots]]\nid = \"support\"\n"
        );
        let set = load_bots(&text, dir.path()).expect("loads");
        let envs: Vec<Option<&str>> = set
            .iter()
            .map(|b| b.telegram_token_env.as_deref())
            .collect();
        assert_eq!(envs, [Some("NS_TG_SALES"), None, None]);
        assert_eq!(set[0].app.http.public_url, "https://bot.example.com");
        let telegram = set[0].app.telegram.as_ref().expect("[telegram]");
        assert_eq!(telegram.api_base, "https://telegram.test");

        // Left out, the Bot API is Telegram's own.
        let plain = format!("{BASE}[telegram]\n");
        let set = load_bots(&plain, dir.path()).expect("loads");
        let telegram = set[0].app.telegram.as_ref().expect("[telegram]");
        assert_eq!(
            telegram.api_base,
            nschannel_http::telegram::DEFAULT_API_BASE
        );
        assert_eq!(set[0].telegram_token_env, None);
    }

    /// Telegram plan T2: two bots naming one variable are refused, both named, and so is a token
    /// on `[telegram]` beside `[[bots]]`. Without `[[bots]]`, `[telegram] token_env` is `local`'s.
    #[test]
    fn a_telegram_token_named_twice_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let refused = |text: &str| {
            load_bots(text, dir.path())
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| panic!("accepted:\n{text}"))
        };
        let twice = format!(
            "{BASE}[[bots]]\nid = \"sales\"\ntelegram_token_env = \"NS_TG\"\n\
             [[bots]]\nid = \"returns\"\ntelegram_token_env = \"NS_TG\"\n"
        );
        let err = refused(&twice);
        assert!(
            err.contains("\"sales\"") && err.contains("returns") && err.contains("NS_TG"),
            "{err}"
        );

        let beside = format!("{BASE}[telegram]\ntoken_env = \"NS_TG\"\n[[bots]]\nid = \"sales\"\n");
        assert!(refused(&beside).contains("token_env"));

        let implicit = format!("{BASE}[telegram]\ntoken_env = \"NS_TG_LOCAL\"\n");
        let set = load_bots(&implicit, dir.path()).expect("the implicit bot");
        assert_eq!(set[0].id, crate::DEFAULT_BOT);
        assert_eq!(set[0].telegram_token_env.as_deref(), Some("NS_TG_LOCAL"));
    }

    /// A `[whatsapp]` section that no number uses would open no webhook and
    /// say nothing; refused, with `[[bots]]` and without.
    #[test]
    fn a_whatsapp_section_with_no_number_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wa = "[whatsapp]\naccess_token_env = \"T\"\napp_secret_env = \"S\"\n\
                  ";
        for text in [
            format!("{BASE}{wa}"),
            format!("{BASE}{wa}[[bots]]\nid = \"sales\"\n"),
        ] {
            let err = load_bots(&text, dir.path())
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| panic!("accepted:\n{text}"));
            assert!(
                err.contains("[whatsapp]") && err.contains("no number"),
                "{err}"
            );
        }
    }

    #[test]
    fn a_bot_id_that_is_not_a_file_name_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let long = "a".repeat(65);
        for id in ["", "../up", "a.b", "a b", "a/b", long.as_str()] {
            let text = format!("{BASE}[[bots]]\nid = \"{id}\"\n");
            let err = load_bots(&text, dir.path())
                .err()
                .map(|e| e.to_string())
                .unwrap_or_else(|| panic!("{id:?} was accepted"));
            assert!(err.contains("bot "), "{id:?}: {err}");
        }
        let max = "a".repeat(64);
        let text = format!("{BASE}[[bots]]\nid = \"{max}\"\n[[bots]]\nid = \"A-z_09\"\n");
        load_bots(&text, dir.path()).expect("64 characters and the whole charset are fine");
    }

    /// S3: each listed bot learns into `<stem>.<id>.<ext>`, even a single one, and the implicit
    /// `local` keeps today's files.
    #[test]
    fn two_bots_get_their_own_learned_and_ledger_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let paths = |b: &BotConfig| {
            (
                b.app.evolution.learned_path.clone(),
                b.app.evolution.ledger_path.clone(),
            )
        };
        let local = load_bots(BASE, dir.path()).expect("loads");
        assert_eq!(
            paths(&local[0]),
            ("learned.toml".into(), "evolution-ledger.json".into())
        );

        let two = format!("{BASE}[[bots]]\nid = \"sales\"\n[[bots]]\nid = \"returns\"\n");
        let bots = load_bots(&two, dir.path()).expect("loads");
        assert_eq!(
            paths(&bots[0]),
            (
                "learned.sales.toml".into(),
                "evolution-ledger.sales.json".into()
            )
        );
        assert_eq!(
            paths(&bots[1]),
            (
                "learned.returns.toml".into(),
                "evolution-ledger.returns.json".into()
            )
        );

        let one = format!(
            "{BASE}[evolution]\nlearned_path = \"data/rules.v2/learned.toml\"\n\
             ledger_path = \"ledger\"\n[[bots]]\nid = \"sales\"\n"
        );
        let bots = load_bots(&one, dir.path()).expect("loads");
        assert_eq!(
            paths(&bots[0]),
            (
                "data/rules.v2/learned.sales.toml".into(),
                "ledger.sales".into()
            ),
            "one listed bot is derived too; a dot in a folder is not the extension"
        );
    }

    /// S4c: every bot, listed or the implicit `local`, one alone or two, learns only from the
    /// sessions that start with its id; every session id starts with its bot.
    #[test]
    fn every_bot_mines_only_its_own_sessions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = |b: &BotConfig| {
            b.app
                .evolution
                .pass_config(false, &b.app.memory, &b.app.models)
                .session_prefix
        };
        let local = load_bots(BASE, dir.path()).expect("loads");
        assert_eq!(prefix(&local[0]), Some("local/".to_string()));

        let one = format!("{BASE}[[bots]]\nid = \"sales\"\n");
        let bots = load_bots(&one, dir.path()).expect("loads");
        assert_eq!(prefix(&bots[0]), Some("sales/".to_string()));

        let two = format!("{BASE}[[bots]]\nid = \"sales\"\n[[bots]]\nid = \"returns\"\n");
        let bots = load_bots(&two, dir.path()).expect("loads");
        assert_eq!(prefix(&bots[0]), Some("sales/".to_string()));
        assert_eq!(prefix(&bots[1]), Some("returns/".to_string()));
    }

    /// S3d: the store's own upkeep runs in one pass per store, the first bot's.
    #[test]
    fn only_the_first_bot_runs_the_store_wide_steps() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wide = |b: &BotConfig| {
            b.app
                .evolution
                .pass_config(false, &b.app.memory, &b.app.models)
                .store_wide
        };
        let local = load_bots(BASE, dir.path()).expect("loads");
        assert!(wide(&local[0]));

        let one = format!("{BASE}[[bots]]\nid = \"sales\"\n");
        assert!(wide(&load_bots(&one, dir.path()).expect("loads")[0]));

        let three = format!(
            "{BASE}[[bots]]\nid = \"sales\"\n[[bots]]\nid = \"returns\"\n[[bots]]\nid = \"hr\"\n"
        );
        let bots = load_bots(&three, dir.path()).expect("loads");
        assert_eq!(
            bots.iter().map(wide).collect::<Vec<_>>(),
            vec![true, false, false]
        );
    }

    /// S5b: the shared sections without an `[llm]`, which each model test writes itself.
    const MODEL_BASE: &str = "[store]\npath = \"ns.sqlite\"\n";

    /// S5b: config.toml's `[llm]` with an emitter key variable and shape, and three bots: one on
    /// its own model with the same provider, one on another provider, one with none.
    fn bot_models(dir: &Path, extra: &str) -> Vec<BotConfig> {
        let text = format!(
            "{MODEL_BASE}[llm]\nprovider = \"openrouter\"\n\
             [llm.emitter]\nmodel = \"shop/default\"\napi_key_env = \"SHOP_KEY\"\n\
             reasoning = \"low\"\nmax_tokens = 900\n{extra}\
             [[bots]]\nid = \"sales\"\nmodel = \"shop/sales\"\n\
             [[bots]]\nid = \"returns\"\nmodel = \"mistral:mistral-small-latest\"\n\
             [[bots]]\nid = \"plain\"\n"
        );
        load_bots(&text, dir).expect("loads")
    }

    fn emitter(bot: &BotConfig) -> crate::config::RoleTarget {
        bot.app
            .llm
            .role(crate::config::Role::Emitter)
            .expect("resolves")
    }

    /// S5b: a bot's `model` is its emitter's; a bot without one keeps config.toml's, and so does
    /// a bot listed after one that set its own.
    #[test]
    fn a_bot_s_model_replaces_the_emitter_s_and_the_next_bot_keeps_config_toml_s() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bots = bot_models(dir.path(), "");
        assert_eq!(emitter(&bots[0]).model, "shop/sales");
        assert_eq!(
            emitter(&bots[0]).api_key_env,
            "SHOP_KEY",
            "same provider, same key"
        );
        assert_eq!(bots[0].app.llm.emitter.reasoning.as_deref(), Some("low"));
        assert_eq!(emitter(&bots[2]).model, "shop/default");
        assert!(
            bots[2].app.shared_llm.is_none(),
            "no model of its own, nothing kept aside"
        );
    }

    /// S5b: a `provider:` prefix brings that provider's endpoint and key variable, even with
    /// `[llm.emitter] api_key_env` set in config.toml.
    #[test]
    fn a_prefixed_bot_model_brings_its_provider_s_endpoint_and_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bots = bot_models(dir.path(), "");
        let returns = emitter(&bots[1]);
        assert_eq!(returns.model, "mistral-small-latest");
        assert_eq!(returns.base_url.as_deref(), Some("https://api.mistral.ai"));
        assert_eq!(returns.api_key_env, "MISTRAL_API_KEY");
    }

    /// S5b: a bot that moves to another provider leaves config.toml's reasoning and token cap
    /// behind, as `NS_PROVIDER` does; one that stays keeps them.
    #[test]
    fn a_bot_on_another_provider_drops_the_emitter_s_shape() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bots = bot_models(dir.path(), "");
        assert_eq!(bots[1].app.llm.emitter.reasoning, None);
        assert_eq!(bots[1].app.llm.emitter.max_tokens, None);
        assert_eq!(bots[0].app.llm.emitter.max_tokens, Some(900));
    }

    /// S5b: the summarizer follows a bot's model, prefix included, unless config.toml names the
    /// summarizer's own.
    #[test]
    fn the_summarizer_follows_a_bot_s_model_unless_config_names_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let summarizer = |bot: &BotConfig| {
            bot.app
                .llm
                .role(crate::config::Role::Summarizer)
                .expect("resolves")
        };
        let follows = bot_models(dir.path(), "");
        assert_eq!(summarizer(&follows[0]).model, "shop/sales");
        assert_eq!(summarizer(&follows[1]).model, "mistral-small-latest");
        assert_eq!(summarizer(&follows[1]).api_key_env, "MISTRAL_API_KEY");
        let own = bot_models(dir.path(), "[llm.summarizer]\nmodel = \"shop/summary\"\n");
        // Every bot's summarizer is then config.toml's, the one on Mistral included.
        let plain = summarizer(&own[2]);
        for bot in &own {
            assert_eq!(summarizer(bot).model, "shop/summary", "{}", bot.id);
            assert_eq!(summarizer(bot).api_key_env, plain.api_key_env, "{}", bot.id);
            assert_eq!(summarizer(bot).base_url, plain.base_url, "{}", bot.id);
        }
    }

    /// S5b: a blank `model` is no model, as a blank `persona_text` is no text.
    #[test]
    fn a_blank_bot_model_is_no_model() {
        let dir = tempfile::tempdir().expect("tempdir");
        let text = format!(
            "{MODEL_BASE}[llm]\nprovider = \"openrouter\"\n[llm.emitter]\nmodel = \"shop/default\"\n\
             [[bots]]\nid = \"sales\"\nmodel = \"  \"\n"
        );
        let bots = load_bots(&text, dir.path()).expect("loads");
        assert_eq!(emitter(&bots[0]).model, "shop/default");
        assert!(bots[0].app.shared_llm.is_none());
    }

    /// S5b: `NS_MODEL` still overrides every bot, its own model included, and what they share.
    #[test]
    fn ns_model_still_overrides_every_bot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut bots = bot_models(dir.path(), "");
        for bot in &mut bots {
            bot.app
                .apply_llm_overrides(None, Some("ops/override".into()));
            assert_eq!(emitter(bot).model, "ops/override", "{}", bot.id);
            let shared = bot
                .app
                .shared_llm()
                .role(crate::config::Role::Emitter)
                .expect("resolves");
            assert_eq!(shared.model, "ops/override", "{}", bot.id);
        }
    }

    // ---- page plan O1: a bot's own settings over Shared's ----

    /// Shared for the overlay tests: an `[llm]` on OpenRouter with an emitter key and shape, a
    /// `[memory]` and a `[router]` list of its own, and `[engine]` with its two required keys.
    const OVERLAY_BASE: &str = "[store]\npath = \"ns.sqlite\"\n\
        [engine]\nmax_iterations = 5\nmax_emit_retries = 3\n\
        [memory]\nwindow_turns = 7\nsummary_every_turns = 3\n\
        [router]\nrecall_cues = [\"before\", \"earlier\"]\n\
        [llm]\nprovider = \"openrouter\"\n\
        [llm.emitter]\nmodel = \"shop/default\"\napi_key_env = \"SHOP_KEY\"\n\
        reasoning = \"low\"\nmax_tokens = 900\n";

    /// `OVERLAY_BASE` with these bots, loaded; the refusal as its text.
    fn overlay_bots(bots: &[(&str, &str)]) -> Result<Vec<BotConfig>, String> {
        let dir = tempfile::tempdir().expect("tempdir");
        load_bots(&with_bots(OVERLAY_BASE, bots), dir.path()).map_err(|e| e.to_string())
    }

    fn refused(bots: &[(&str, &str)]) -> String {
        overlay_bots(bots).err().expect("refused")
    }

    fn role_of(bot: &BotConfig, role: crate::config::Role) -> crate::config::RoleTarget {
        bot.app.llm.role(role).expect("resolves")
    }

    /// O1: each of the seven overlay tables parses into the entry, kept as written.
    #[test]
    fn each_overlay_table_parses_into_the_bot_entry() {
        let text = with_bots(
            OVERLAY_BASE,
            &[(
                "sales",
                "llm.act_and_answer = true\nengine.max_iterations = 9\nmemory.window_turns = 10\n\
                 evolution.max_notes = 5\nrouter.enabled = false\nchat.elements = true\n\
                 templates.greet = \"hi\"",
            )],
        );
        let app = AppConfig::parse(&text).expect("parses");
        let entry = &app.bots[0];
        let one = |table: &Option<toml::Table>, key: &str| {
            let table = table.as_ref().expect("the table is there");
            assert_eq!(table.len(), 1, "only what was written: {table:?}");
            table.get(key).cloned().expect("the key")
        };
        use toml::Value::{Boolean, Integer, String as Text};
        assert_eq!(one(&entry.llm, "act_and_answer"), Boolean(true));
        assert_eq!(one(&entry.engine, "max_iterations"), Integer(9));
        assert_eq!(one(&entry.memory, "window_turns"), Integer(10));
        assert_eq!(one(&entry.evolution, "max_notes"), Integer(5));
        assert_eq!(one(&entry.router, "enabled"), Boolean(false));
        assert_eq!(one(&entry.chat, "elements"), Boolean(true));
        assert_eq!(one(&entry.templates, "greet"), Text("hi".into()));
    }

    /// O1: a key the bot sets is its own, a key it leaves out is Shared's, and another bot keeps
    /// Shared's.
    #[test]
    fn an_overlay_key_left_out_takes_shared_s_and_another_bot_keeps_shared_s() {
        let bots =
            overlay_bots(&[("sales", "memory.window_turns = 10"), ("returns", "")]).expect("loads");
        assert_eq!(bots[0].app.memory.window_turns, 10, "the bot's own");
        assert_eq!(bots[0].app.memory.summary_every_turns, 3, "Shared's");
        assert_eq!(
            bots[1].app.memory.window_turns, 7,
            "another bot keeps Shared's"
        );
    }

    /// O1 (hazard 6): a list in an overlay replaces Shared's whole list.
    #[test]
    fn a_list_in_an_overlay_replaces_shared_s_list() {
        let bots = overlay_bots(&[("sales", "router.recall_cues = [\"again\"]")]).expect("loads");
        assert_eq!(bots[0].app.router.recall_cues, ["again"]);
    }

    /// O1 (hazard 1): every path in `BOT_OVERRIDES` changes the bot's parsed config, so no
    /// listed key is accepted and then ignored.
    #[test]
    fn every_bot_override_path_changes_the_bot() {
        // (path, value, a line both loads carry): the interval needs a key of its own, or it
        // would be refused for pacing Shared's endpoint and key two ways.
        let cases: &[(&str, &str, &str)] = &[
            ("llm.provider", "\"mistral\"", ""),
            ("llm.base_url", "\"https://api.mistral.ai\"", ""),
            ("llm.api_key_env", "\"NS_OWN_KEY\"", ""),
            (
                "llm.min_interval_ms",
                "250",
                "llm.api_key_env = \"NS_OWN_KEY\"",
            ),
            ("llm.prompt_cache", "true", ""),
            ("llm.prompt_cache_emitter", "true", ""),
            ("llm.schema_profile", "\"slim\"", ""),
            ("llm.act_and_answer", "true", ""),
            ("llm.emitter.base_url", "\"https://api.mistral.ai\"", ""),
            ("llm.emitter.api_key_env", "\"NS_OWN_KEY\"", ""),
            ("llm.emitter.reasoning", "\"high\"", ""),
            ("llm.emitter.max_tokens", "123", ""),
            ("llm.emitter.sampling", "\"none\"", ""),
            ("llm.emitter.thinking", "false", ""),
            ("llm.summarizer.model", "\"shop/summary\"", ""),
            (
                "llm.summarizer.base_url",
                "\"https://openrouter.ai/api\"",
                "",
            ),
            ("llm.summarizer.api_key_env", "\"NS_OWN_KEY\"", ""),
            ("llm.summarizer.reasoning", "\"high\"", ""),
            ("llm.summarizer.max_tokens", "123", ""),
            ("llm.summarizer.sampling", "\"none\"", ""),
            ("llm.summarizer.thinking", "false", ""),
            ("engine.max_iterations", "9", ""),
            ("engine.max_emit_retries", "1", ""),
            ("engine.confirm_irreversible", "false", ""),
            ("engine.worker_slots", "2", ""),
            ("engine.serve_worker_slots", "2", ""),
            ("memory.window_turns", "10", ""),
            ("memory.record_max_chars", "301", ""),
            ("memory.line_max_chars", "121", ""),
            ("memory.facts_in_context", "11", ""),
            ("memory.reply_grounding_check", "false", ""),
            ("memory.max_echo_ratio", "0.9", ""),
            ("memory.remember_residual", "\"never\"", ""),
            ("memory.pinned_max", "6", ""),
            ("memory.relevant_max", "6", ""),
            ("memory.summary_guidelines", "[\"be brief\"]", ""),
            ("memory.obligations_max", "4", ""),
            ("memory.obligation_check", "true", ""),
            ("memory.guidance_max", "7", ""),
            ("memory.archive_foreign_notes", "true", ""),
            ("memory.trace_verbatim_lines", "4", ""),
            ("memory.tool_result_max_chars", "999", ""),
            ("memory.prompt_budget_tokens", "5000", ""),
            ("memory.budget_mode", "\"enforce\"", ""),
            ("memory.show_budget_line", "true", ""),
            ("memory.recall_sessions", "2", ""),
            ("memory.summary_every_turns", "5", ""),
            ("memory.summary_rebuild_every", "4", ""),
            ("memory.summary_max_chars", "700", ""),
            ("memory.summary_input_max_chars", "5000", ""),
            ("memory.recall_top_k", "4", ""),
            ("memory.exemplars_max", "1", ""),
            ("evolution.enabled", "false", ""),
            ("evolution.idle_after_secs", "60", ""),
            ("evolution.regression_budget", "3", ""),
            ("evolution.probe_budget_turns", "10", ""),
            ("evolution.max_notes", "5", ""),
            ("evolution.regression_replay_cap", "50", ""),
            ("evolution.reask_jaccard", "0.7", ""),
            ("router.enabled", "false", ""),
            ("router.recall_cues", "[\"again\"]", ""),
            ("router.task_cues", "[\"do\"]", ""),
            ("router.depth", "\"adaptive\"", ""),
            ("router.chat_tools", "[]", ""),
            ("chat.elements", "true", ""),
            ("chat.labels.continue", "\"Go on\"", ""),
            ("chat.labels.not_now", "\"Later\"", ""),
            ("chat.labels.confirm", "\"Yes\"", ""),
            ("chat.labels.cancel", "\"No\"", ""),
            ("chat.labels.choose", "\"Pick\"", ""),
            ("chat.labels.please_send", "\"Send\"", ""),
            ("templates", "{ greet = \"hi\" }", ""),
        ];
        let listed: Vec<&str> = cases.iter().map(|(path, _, _)| *path).collect();
        assert_eq!(
            listed, BOT_OVERRIDES,
            "one case per listed path, in its order"
        );
        for (path, value, both) in cases {
            let plain = overlay_bots(&[("sales", both)]).expect("plain loads");
            let own = overlay_bots(&[("sales", &format!("{both}\n{path} = {value}"))])
                .unwrap_or_else(|e| panic!("{path}: {e}"));
            assert_ne!(plain[0].app, own[0].app, "{path} changed nothing");
        }
    }

    /// O1: `[bots.store]` is refused naming the bot and the key, and saying it is Shared's.
    #[test]
    fn a_bots_store_table_is_refused_naming_the_bot_and_shared() {
        let err = refused(&[("sales", "[bots.store]\npath = \"x.sqlite\"")]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("`store`") && err.contains("Shared"), "{err}");
    }

    /// O1: a store-wide `[memory]` knob is Shared's only.
    #[test]
    fn a_store_wide_memory_knob_in_a_bot_is_refused() {
        let err = refused(&[("sales", "memory.activation_weight = 1.0")]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("memory.activation_weight"), "{err}");
        assert!(err.contains("Shared"), "{err}");
    }

    /// O1 (hazard 1): a misspelt overlay key is refused rather than ignored.
    #[test]
    fn an_unknown_overlay_key_is_refused_naming_bot_and_key() {
        let err = refused(&[("sales", "memory.windw_turns = 10")]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("memory.windw_turns"), "{err}");
    }

    /// O1: a value of the wrong type is refused with the parser's message and the key.
    #[test]
    fn an_overlay_value_of_the_wrong_type_is_refused_naming_bot_and_key() {
        let err = refused(&[("sales", "memory.window_turns = \"ten\"")]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("window_turns"), "{err}");
        assert!(err.contains("invalid type"), "{err}");
    }

    /// O1 (Q9): a bot that sets only its key keeps Shared's provider, model and shape.
    #[test]
    fn a_bot_with_only_its_own_key_keeps_shared_s_provider_model_and_shape() {
        let bots = overlay_bots(&[("sales", "llm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"")])
            .expect("loads");
        let sales = &bots[0];
        for role in [
            crate::config::Role::Emitter,
            crate::config::Role::Summarizer,
        ] {
            let target = role_of(sales, role);
            assert_eq!(target.api_key_env, "NS_BOT_SALES_LLM_KEY", "{role:?}");
            assert_eq!(target.model, "shop/default", "{role:?}");
            assert_eq!(target.base_url_or_default(), "https://openrouter.ai/api");
        }
        assert_eq!(sales.app.llm.emitter.reasoning.as_deref(), Some("low"));
        assert_eq!(sales.app.llm.emitter.max_tokens, Some(900));
    }

    /// `OVERLAY_BASE` with this `[llm.summarizer]` table, these bots loaded.
    fn summarizer_bots(summarizer: &str, bots: &[(&str, &str)]) -> Vec<BotConfig> {
        let base = format!("{OVERLAY_BASE}[llm.summarizer]\n{summarizer}\n");
        let dir = tempfile::tempdir().expect("tempdir");
        load_bots(&with_bots(&base, bots), dir.path()).expect("loads")
    }

    const KEY_ONLY: &[(&str, &str)] = &[("sales", "llm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"")];

    /// F2 (review M3, Q9): a key-only bot keeps a summarizer Shared points at an endpoint of its
    /// own, with that role's own key; the emitter takes the bot's key.
    #[test]
    fn a_key_only_bot_keeps_shared_s_local_summarizer_endpoint_and_its_key() {
        let bots = summarizer_bots(
            "model = \"llama3\"\nbase_url = \"http://localhost:11434/v1\"\n\
             api_key_env = \"LOCAL_KEY\"",
            KEY_ONLY,
        );
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(
            summarizer.base_url_or_default(),
            "http://localhost:11434/v1"
        );
        assert_eq!(summarizer.model, "llama3");
        assert_eq!(summarizer.api_key_env, "LOCAL_KEY", "not the bot's key");
        let emitter = role_of(&bots[0], crate::config::Role::Emitter);
        assert_eq!(emitter.base_url_or_default(), "https://openrouter.ai/api");
        assert_eq!(emitter.api_key_env, "NS_BOT_SALES_LLM_KEY");
    }

    /// F2: a summarizer on an endpoint of its own with no key of its own keeps the key Shared
    /// resolves for it, never the bot's key pasted for the emitter's provider.
    #[test]
    fn a_key_only_bot_s_key_stays_off_a_summarizer_endpoint_of_its_own() {
        let shared = summarizer_bots(
            "model = \"llama3\"\nbase_url = \"http://localhost:11434/v1\"",
            &[("returns", "")],
        );
        let resolved = role_of(&shared[0], crate::config::Role::Summarizer).api_key_env;
        let bots = summarizer_bots(
            "model = \"llama3\"\nbase_url = \"http://localhost:11434/v1\"",
            KEY_ONLY,
        );
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(
            summarizer.base_url_or_default(),
            "http://localhost:11434/v1"
        );
        assert_eq!(summarizer.api_key_env, resolved);
        assert_ne!(summarizer.api_key_env, "NS_BOT_SALES_LLM_KEY");
    }

    /// F2: a summarizer Shared sets on the emitter's endpoint with a key of its own takes the
    /// key-only bot's key, as a summarizer that follows the emitter does.
    #[test]
    fn a_key_only_bot_s_key_reaches_a_summarizer_on_the_emitter_s_endpoint() {
        let bots = summarizer_bots(
            "base_url = \"https://openrouter.ai/api/\"\napi_key_env = \"SUMMARY_KEY\"",
            KEY_ONLY,
        );
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(
            summarizer.base_url_or_default(),
            "https://openrouter.ai/api/"
        );
        assert_eq!(summarizer.api_key_env, "NS_BOT_SALES_LLM_KEY");
    }

    /// F3 (review M4, case A): a bot on an endpoint of its own with no key of its own would send
    /// the default key there; refused naming the bot and the key field.
    #[test]
    fn a_bot_on_its_own_base_url_without_its_own_key_is_refused() {
        let err = refused(&[(
            "sales",
            "model = \"other/model\"\nllm.base_url = \"https://other.example/v1\"",
        )]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("emitter"), "{err}");
        assert!(err.contains("OPENROUTER_API_KEY"), "{err}");
        assert!(err.contains("llm.api_key_env"), "{err}");
    }

    /// F3 (review M4, case B): a summarizer the bot moves to an endpoint of its own would send
    /// Shared's key there; refused naming the bot and the summarizer.
    #[test]
    fn a_bot_s_own_summarizer_base_url_without_its_own_key_is_refused() {
        let err = refused(&[(
            "sales",
            "llm.summarizer.base_url = \"https://other.example/v1\"",
        )]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("summarizer"), "{err}");
        assert!(err.contains("llm.summarizer.api_key_env"), "{err}");
    }

    /// F3: the same endpoint of its own with the bot's own `llm.api_key_env` loads on that key.
    #[test]
    fn a_bot_on_its_own_base_url_with_its_own_key_loads() {
        let bots = overlay_bots(&[(
            "sales",
            "model = \"other/model\"\nllm.base_url = \"https://other.example/v1\"\n\
             llm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"",
        )])
        .expect("loads");
        let emitter = role_of(&bots[0], crate::config::Role::Emitter);
        assert_eq!(emitter.base_url_or_default(), "https://other.example/v1");
        assert_eq!(emitter.api_key_env, "NS_BOT_SALES_LLM_KEY");
    }

    /// F3: a summarizer moved by the bot with the bot's own `llm.api_key_env` loads on that key.
    #[test]
    fn a_bot_s_own_summarizer_base_url_with_its_own_key_loads() {
        let bots = overlay_bots(&[(
            "sales",
            "llm.summarizer.base_url = \"https://other.example/v1\"\n\
             llm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"",
        )])
        .expect("loads");
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(summarizer.base_url_or_default(), "https://other.example/v1");
        assert_eq!(summarizer.api_key_env, "NS_BOT_SALES_LLM_KEY");
    }

    /// Shared's summarizer on a host of its own, with that host's own key.
    const INTERNAL_SUMMARIZER: &str =
        "base_url = \"https://llm.internal.example/v1\"\napi_key_env = \"INTERNAL_KEY\"";

    /// `OVERLAY_BASE` with this `[llm.summarizer]` table and these bots; the refusal as its text.
    fn summarizer_load(summarizer: &str, bots: &[(&str, &str)]) -> Result<Vec<BotConfig>, String> {
        let base = format!("{OVERLAY_BASE}[llm.summarizer]\n{summarizer}\n");
        let dir = tempfile::tempdir().expect("tempdir");
        load_bots(&with_bots(&base, bots), dir.path()).map_err(|e| e.to_string())
    }

    /// G1 (fix review 1a): a bot pointed at the host of Shared's summarizer, with no key of its
    /// own, would send the default key there: the host is Shared's, but not with that key.
    #[test]
    fn a_bot_on_shared_s_summarizer_host_without_that_host_s_key_is_refused() {
        let err = summarizer_load(
            INTERNAL_SUMMARIZER,
            &[(
                "sales",
                "model = \"x\"\nllm.base_url = \"https://llm.internal.example/v1\"",
            )],
        )
        .err()
        .expect("refused");
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("OPENROUTER_API_KEY"), "{err}");
        assert!(err.contains("llm.api_key_env"), "{err}");
    }

    /// G1 (fix review 1b): a bot that moves its summarizer onto Shared's emitter host sends that
    /// host's key there, never the key Shared's summarizer uses on its own host.
    #[test]
    fn a_summarizer_moved_to_shared_s_emitter_host_leaves_shared_s_summarizer_key_behind() {
        let bots = summarizer_load(
            INTERNAL_SUMMARIZER,
            &[(
                "sales",
                "llm.summarizer.base_url = \"https://openrouter.ai/api\"",
            )],
        )
        .expect("loads");
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(
            summarizer.base_url_or_default(),
            "https://openrouter.ai/api"
        );
        assert_ne!(summarizer.api_key_env, "INTERNAL_KEY");
        assert_eq!(summarizer.api_key_env, "OPENROUTER_API_KEY");
    }

    /// G1 (fix review 2): with Shared's summarizer on a host of its own, a bot that moves its
    /// summarizer and names its own key loads on that key, as it does when Shared has none.
    #[test]
    fn a_bot_s_own_summarizer_base_url_with_its_own_key_loads_over_shared_s_own_host() {
        let bots = summarizer_load(
            "model = \"llama3\"\nbase_url = \"http://localhost:11434/v1\"\n\
             api_key_env = \"LOCAL_KEY\"",
            &[(
                "sales",
                "llm.api_key_env = \"MINE\"\n\
                 llm.summarizer.base_url = \"https://other.example/v1\"",
            )],
        )
        .expect("loads");
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(summarizer.base_url_or_default(), "https://other.example/v1");
        assert_eq!(summarizer.api_key_env, "MINE");
    }

    /// G3: a bot that puts its summarizer on the host Shared's summarizer uses with a key of its
    /// own, and names only its emitter's key (`llm.api_key_env`), would send that key to Shared's
    /// host: refused, naming the summarizer's own key field.
    #[test]
    fn a_bot_s_key_is_not_sent_to_shared_s_summarizer_host_unless_named_for_the_summarizer() {
        let err = summarizer_load(
            INTERNAL_SUMMARIZER,
            &[(
                "sales",
                "llm.api_key_env = \"MINE\"\n\
                 llm.summarizer.base_url = \"https://llm.internal.example/v1\"",
            )],
        )
        .err()
        .expect("refused");
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("MINE"), "{err}");
        assert!(err.contains("llm.summarizer.api_key_env"), "{err}");
    }

    /// G3: the same bot loads once it names the summarizer's key itself.
    #[test]
    fn a_bot_s_summarizer_key_named_for_shared_s_summarizer_host_loads() {
        let bots = summarizer_load(
            INTERNAL_SUMMARIZER,
            &[(
                "sales",
                "llm.api_key_env = \"MINE\"\n\
                 llm.summarizer.base_url = \"https://llm.internal.example/v1\"\n\
                 llm.summarizer.api_key_env = \"MINE\"",
            )],
        )
        .expect("loads");
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(summarizer.api_key_env, "MINE");
    }

    /// G3: a bot that moves its emitter to that host too keeps its summarizer with its emitter,
    /// on its own key: the host is the bot's own account then.
    #[test]
    fn a_bot_on_shared_s_summarizer_host_for_both_roles_loads_on_its_own_key() {
        let bots = summarizer_load(
            INTERNAL_SUMMARIZER,
            &[(
                "sales",
                "model = \"x\"\nllm.base_url = \"https://llm.internal.example/v1\"\n\
                 llm.api_key_env = \"MINE\"\n\
                 llm.summarizer.base_url = \"https://llm.internal.example/v1\"",
            )],
        )
        .expect("loads");
        let summarizer = role_of(&bots[0], crate::config::Role::Summarizer);
        assert_eq!(summarizer.api_key_env, "MINE");
    }

    /// G1 (fix review 10): a bot that spells out a preset's endpoint for its emitter alone, with
    /// no key named, sends that preset's key there.
    #[test]
    fn a_bot_on_a_preset_s_emitter_base_url_without_its_own_key_uses_the_preset_s_key() {
        let bots = overlay_bots(&[("sales", "llm.emitter.base_url = \"https://api.mistral.ai\"")])
            .expect("loads");
        let emitter = role_of(&bots[0], crate::config::Role::Emitter);
        assert_eq!(emitter.base_url_or_default(), "https://api.mistral.ai");
        assert_eq!(emitter.api_key_env, "MISTRAL_API_KEY");
    }

    /// F3: a bot on a preset of its own with no key named uses that preset's key, and loads.
    #[test]
    fn a_bot_on_its_own_preset_without_its_own_key_loads_on_the_preset_s_key() {
        let bots = overlay_bots(&[(
            "sales",
            "model = \"mistral-small-latest\"\nllm.provider = \"mistral\"",
        )])
        .expect("loads");
        let emitter = role_of(&bots[0], crate::config::Role::Emitter);
        assert_eq!(emitter.api_key_env, "MISTRAL_API_KEY");
    }

    /// F3: a bot that spells out a known preset's endpoint, with no provider and no key, is on
    /// that preset and uses its key, never the default.
    #[test]
    fn a_bot_on_a_preset_s_base_url_without_its_own_key_uses_the_preset_s_key() {
        let bots =
            overlay_bots(&[("sales", "llm.base_url = \"https://api.mistral.ai\"")]).expect("loads");
        let emitter = role_of(&bots[0], crate::config::Role::Emitter);
        assert_eq!(emitter.base_url_or_default(), "https://api.mistral.ai");
        assert_eq!(emitter.api_key_env, "MISTRAL_API_KEY");
        assert_ne!(emitter.api_key_env, "OPENROUTER_API_KEY");
    }

    /// F3: a bot on a key-less local preset needs no key of its own.
    #[test]
    fn a_bot_on_a_key_less_local_preset_without_its_own_key_loads() {
        let bots = overlay_bots(&[("sales", "model = \"llama3\"\nllm.provider = \"ollama\"")])
            .expect("loads");
        let emitter = role_of(&bots[0], crate::config::Role::Emitter);
        assert!(emitter.local);
    }

    /// O1 (3c): a bot on another provider leaves Shared's model and shape behind, and with no
    /// model of its own and a provider with no default it is refused.
    #[test]
    fn a_bot_on_another_provider_drops_shared_s_model_and_needs_its_own() {
        let err = refused(&[("sales", "llm.provider = \"openai\"")]);
        assert!(err.contains("\"sales\"") && err.contains("model"), "{err}");

        let bots = overlay_bots(&[("sales", "model = \"gpt-x\"\nllm.provider = \"openai\"")])
            .expect("loads with its own model");
        let emitter = role_of(&bots[0], crate::config::Role::Emitter);
        assert_eq!(emitter.model, "gpt-x");
        assert_eq!(emitter.base_url_or_default(), "https://api.openai.com");
        assert_eq!(
            emitter.api_key_env, "OPENAI_API_KEY",
            "not Shared's SHOP_KEY"
        );
        assert_eq!(bots[0].app.llm.emitter.reasoning, None);
        assert_eq!(bots[0].app.llm.emitter.max_tokens, None);
    }

    /// O1 (hazard 2): a key variable the bot names that a `provider:` prefix would beat is
    /// refused, naming the key and the variable that would win.
    #[test]
    fn a_bot_key_that_a_prefix_model_would_beat_is_refused() {
        let err = refused(&[(
            "sales",
            "model = \"mistral:mistral-small-latest\"\nllm.api_key_env = \"NS_MINE\"",
        )]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("llm.api_key_env"), "{err}");
        assert!(err.contains("MISTRAL_API_KEY"), "{err}");
        assert!(err.contains("`model`"), "{err}");
    }

    /// F2: the exemption for a role Shared keeps on an endpoint of its own does not reach a
    /// summarizer the bot itself moves with a `provider:` prefix: its `llm.api_key_env` is
    /// still refused there.
    #[test]
    fn a_bot_key_beaten_by_the_bot_s_own_summarizer_prefix_is_refused() {
        let err = refused(&[(
            "sales",
            "llm.api_key_env = \"NS_MINE\"
             llm.summarizer.model = \"mistral:mistral-small-latest\"",
        )]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(err.contains("llm.api_key_env"), "{err}");
        assert!(err.contains("MISTRAL_API_KEY"), "{err}");
    }

    /// O1 (hazard 3): a bot pacing Shared's endpoint and key at another interval is refused;
    /// on a key of its own it has its own throttle and loads.
    #[test]
    fn two_intervals_on_one_endpoint_and_key_are_refused() {
        let err = refused(&[("sales", "llm.min_interval_ms = 500")]);
        assert!(err.contains("\"sales\""), "{err}");
        assert!(
            err.contains("min_interval_ms") && err.contains("Shared"),
            "{err}"
        );

        let own = "llm.min_interval_ms = 500\nllm.api_key_env = \"NS_OWN\"";
        overlay_bots(&[("sales", own)]).expect("its own key, its own throttle");
    }

    /// O1: Shared's `[llm]` is kept aside only for a bot with its own `model` or `llm` keys.
    #[test]
    fn shared_llm_is_kept_only_for_a_bot_with_its_own_model_or_llm() {
        let bots = overlay_bots(&[
            ("model", "model = \"shop/sales\""),
            ("llm", "llm.act_and_answer = true"),
            ("memory", "memory.window_turns = 3"),
            ("plain", ""),
        ])
        .expect("loads");
        let kept: Vec<bool> = bots.iter().map(|b| b.app.shared_llm.is_some()).collect();
        assert_eq!(kept, [true, true, false, false]);
    }

    /// O1 (Q10): a bot on its own account still gives the store's encoder and the judge Shared's
    /// account, through `shared_llm()`.
    #[test]
    fn the_encoder_and_judge_account_stays_shared_s_for_a_bot_with_its_own() {
        let bots = overlay_bots(&[
            (
                "sales",
                "llm.provider = \"mistral\"\nllm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"",
            ),
            ("plain", ""),
        ])
        .expect("loads");
        let own = role_of(&bots[0], crate::config::Role::Emitter);
        assert_eq!(own.base_url_or_default(), "https://api.mistral.ai");
        assert_eq!(own.api_key_env, "NS_BOT_SALES_LLM_KEY");
        let shared = bots[0]
            .app
            .shared_llm()
            .role(crate::config::Role::Emitter)
            .expect("resolves");
        assert_eq!(shared, role_of(&bots[1], crate::config::Role::Emitter));
        assert_eq!(shared.api_key_env, "SHOP_KEY");
    }

    /// O1: keys laid over Shared's table give the same config as the same keys written in
    /// Shared's sections.
    #[test]
    fn an_overlay_equals_the_same_keys_written_in_shared() {
        let bots = overlay_bots(&[(
            "sales",
            "memory.window_turns = 10\nrouter.recall_cues = [\"again\"]\nchat.elements = true\n\
             llm.act_and_answer = true\nengine.max_iterations = 9",
        )])
        .expect("loads");
        let written = OVERLAY_BASE
            .replace("window_turns = 7", "window_turns = 10")
            .replace("[\"before\", \"earlier\"]", "[\"again\"]")
            .replace("[llm]\n", "[llm]\nact_and_answer = true\n")
            .replace("max_iterations = 5", "max_iterations = 9")
            + "[chat]\nelements = true\n";
        let dir = tempfile::tempdir().expect("tempdir");
        let shared = load_bots(&with_bots(&written, &[("sales", "")]), dir.path()).expect("loads");
        let (a, b) = (&bots[0].app, &shared[0].app);
        assert_eq!(a.memory, b.memory);
        assert_eq!(a.router, b.router);
        assert_eq!(a.chat, b.chat);
        assert_eq!(a.llm, b.llm);
        assert_eq!(a.engine, b.engine);
    }

    /// O1: a bot's own role shape stays when its `provider:` model leaves Shared's provider: only
    /// Shared's shape is left behind (the S5b shortcut retired).
    #[test]
    fn a_bot_s_own_shape_survives_its_prefixed_model() {
        let bots = overlay_bots(&[(
            "sales",
            "model = \"mistral:mistral-small-latest\"\nllm.emitter.reasoning = \"high\"",
        )])
        .expect("loads");
        let emitter = &bots[0].app.llm.emitter;
        assert_eq!(emitter.reasoning.as_deref(), Some("high"), "its own");
        assert_eq!(emitter.max_tokens, None, "Shared's left behind");
        assert_eq!(
            role_of(&bots[0], crate::config::Role::Emitter).api_key_env,
            "MISTRAL_API_KEY"
        );
    }
}
