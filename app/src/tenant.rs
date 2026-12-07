//! The bots one company runs: `config.toml`, with each `[[bots]]` entry's own fields laid over
//! it (single-company plan, S3), and the shared library (`personas/`, `modules/`, `flows/`) the
//! names in it point at.
//!
//! Refusal is by name, at load. Assembly is already a gate (`HarnessBuilder::build` refuses a
//! missing slot, a duplicate slot and two tools claiming one name), and this keeps it one gate
//! rather than two: a bad bot id, a missing persona, module or flow, and a catalogue section that
//! does not check are all refused here, each naming the bot and the file, rather than silently
//! defaulted.
//!
//! The company overlays (`tenants/<id>.toml`) are still read here, by `ns-app admin` alone.

use crate::config::{AppConfig, EvolutionSection};
use std::path::Path;

/// Where the company overlays are, relative to the working directory. Only `ns-app admin` reads
/// them; nothing that runs the config looks for the folder.
// shortcut: company overlays only ns-app admin still reads; S5h deletes them.
// Kept for the admin alone: PROCESS_OWNED, holds, load_one, load_overlay, company_config,
// company_flow_root, resolve_own_flows, overlay, names_a_library_persona, and the overlay
// argument of resolve_datastore and datastore_of.
pub(crate) const TENANT_DIR: &str = "tenants";

/// The shared library, beside `tenants/`. A persona is prose; a module is a
/// file of `[[http_component]]` entries — literally the TOML you would
/// otherwise paste into each company's overlay.
///
/// Files, and not a database, for the reason the overlays are files: a file
/// is reviewable and diffable, and the answer that made the tenant set
/// legible should not be given up the first time something else needs
/// storing.
pub(crate) const PERSONA_DIR: &str = "personas";
pub(crate) const MODULE_DIR: &str = "modules";
/// Where each listed bot's own files live, relative to the working directory: `bots/<id>/`.
/// Its flows are in `bots/<id>/flows/`, laid out as the shared `flows/` is (S5c).
pub(crate) const BOT_DIR: &str = "bots";

/// `bots/<id>/`, the root a bot's own flows are read from before the shared library. The id must
/// already be checked ([`valid_library_name`]): it becomes a path segment.
pub(crate) fn bot_flow_root(root: &Path, id: &str) -> std::path::PathBuf {
    root.join(BOT_DIR).join(id)
}

/// One module file: the same shape `[[http_component]]` has in the config,
/// so a module is moved into the library by cutting the entries out of a
/// config and pasting them into a file.
///
/// `deny_unknown_fields` because the failure it prevents is silent: a file
/// spelling the table `[[http_components]]`, or holding something else
/// entirely, would otherwise parse as a module with nothing in it, and the
/// company that named it would simply not have the tools it was sold.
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
/// would put a file from anywhere on the box into every prompt this company
/// sends. Letters, digits, dashes and underscores leave no way to say it.
pub(crate) fn valid_library_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The keys the process owns and an overlay may therefore not set, as dotted
/// paths into the config. `[models]` is the local model service this box runs;
/// everything under `[serve]` named here belongs to the one socket the
/// process listens on — its address, the token it accepts, how it decides
/// who a caller is, and how long a silent client has. A company that could
/// set any of them could take the shard's other tenants off the air, or
/// downgrade the whole listener to a shared token it knows (plan A6).
///
/// `[engine] shard_worker_slots` is the ceiling on turns running at once
/// across every tenant (plan B6): a company sets how many turns *it* runs at
/// once, but raising the shard's would spend the others' concurrency.
///
/// `[auth]` is absent: an overlay may still set it, though `serve` has read
/// one key set from `config.toml` since S3. The wire trace has no config
/// key at all — it is `NS_TRACE`, read by the process — so there is nothing
/// here to refuse for it.
///
/// Since S3 only the admin's overlay check applies this list: a `[[bots]]`
/// entry cannot carry a shared section at all (`BotSection` denies unknown
/// fields).
const PROCESS_OWNED: [&str; 7] = [
    "http",
    "models",
    "serve.listen",
    "serve.token_env",
    "serve.auth",
    "serve.hello_timeout_ms",
    "engine.shard_worker_slots",
];

/// One bot, resolved: the id it is addressed by and the config a factory
/// builds its engine from.
pub(crate) struct BotConfig {
    pub(crate) id: String,
    pub(crate) app: AppConfig,
    /// The WhatsApp numbers this bot answers, with `app.whatsapp`'s secrets.
    pub(crate) whatsapp_numbers: Vec<String>,
    /// Whether serve's web list holds this bot, so a web or TCP token may name it.
    pub(crate) web: bool,
}

/// A tenant set that refused itself, with the tenant and the file named.
#[derive(Debug)]
pub(crate) enum TenantError {
    /// The shared `config.toml` does not parse. No tenant is loadable.
    Base(String),
    /// A tenant was named and its overlay is not there. Never defaulted: a
    /// company whose file is missing would otherwise run on another
    /// company's persona and another company's store.
    Missing { tenant: String, path: String },
    /// The overlay is not parseable TOML, or does not fit the config shape.
    Malformed {
        tenant: String,
        path: String,
        detail: String,
    },
    /// The overlay set a key the process owns.
    ProcessOwned {
        tenant: String,
        path: String,
        key: String,
    },
    /// H5. The overlay names a persona or a module the library does not
    /// hold. Refused here rather than started without it: a company whose
    /// persona silently failed to load would answer in the base's voice,
    /// and a company missing a module would say it cannot do the thing it
    /// was bought for — both of which look like the model having a bad day
    /// rather than a file being absent.
    MissingFromLibrary {
        tenant: String,
        /// "persona", "module" or "flow", for the message.
        kind: &'static str,
        name: String,
        /// The file it should have been.
        path: String,
    },
    /// A module file is there and is not a set of components.
    MalformedModule {
        tenant: String,
        name: String,
        path: String,
        detail: String,
    },
    /// A flow the company names that does not load or does not validate.
    MalformedFlow {
        tenant: String,
        name: String,
        detail: String,
    },
    /// The company's own flow folder holds what it cannot run yet: more than one flow, or a flow
    /// beside a shared `[library] flow`, or a folder that cannot be read.
    CompanyFlows { tenant: String, detail: String },
    /// A library name that is not usable as a file name. Refused before it
    /// is joined onto a directory, because the join is what would turn
    /// `../../secrets` into a file read.
    BadLibraryName {
        tenant: String,
        kind: &'static str,
        name: String,
    },
    /// Two modules this company named define the same tool. Dropping one
    /// silently would leave an operator who had just added a module looking
    /// at a tool that still calls the old endpoint.
    ModuleToolClash {
        tenant: String,
        tool: String,
        a: String,
        b: String,
    },
    /// DS-7: the company's `[datastore]` section, read by
    /// `nsdatastore::DatastoreConfig`, does not check: an unknown `kind`, a
    /// missing `[datastore.source]`, a bad address or duration.
    Datastore { tenant: String, detail: String },
    /// A `[[bots]]` entry that cannot be one: an id that is not a file name, or one that equals
    /// another bot's ignoring case.
    Bot { bot: String, detail: String },
}

impl std::fmt::Display for TenantError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Base(e) => write!(f, "config.toml: {e}"),
            Self::Missing { tenant, path } => write!(
                f,
                "tenant {tenant:?}: {path} is missing — a tenant is its overlay, \
                 and a missing one is refused rather than defaulted to the base config."
            ),
            Self::Malformed {
                tenant,
                path,
                detail,
            } => write!(f, "tenant {tenant:?}: {path}: {detail}"),
            Self::ProcessOwned { tenant, path, key } => write!(
                f,
                "tenant {tenant:?}: {path}: {key} is owned by the process and cannot be \
                 set per tenant."
            ),
            Self::MissingFromLibrary {
                tenant,
                kind,
                name,
                path,
            } => write!(
                f,
                "tenant {tenant:?}: {kind} {name:?} is not in the library — it should be \
                 {path}. A named {kind} that is not there is refused rather than skipped."
            ),
            Self::MalformedModule {
                tenant,
                name,
                path,
                detail,
            } => write!(f, "tenant {tenant:?}: module {name:?}: {path}: {detail}"),
            Self::MalformedFlow {
                tenant,
                name,
                detail,
            } => write!(f, "tenant {tenant:?}: flow {name:?}: {detail}"),
            Self::CompanyFlows { tenant, detail } => write!(f, "tenant {tenant:?}: {detail}"),
            Self::BadLibraryName { tenant, kind, name } => write!(
                f,
                "tenant {tenant:?}: {name:?} is not usable as a {kind} name — letters, \
                 digits, dashes and underscores, because it names a file."
            ),
            Self::ModuleToolClash { tenant, tool, a, b } => write!(
                f,
                "tenant {tenant:?}: modules {a:?} and {b:?} both define the tool {tool:?} — \
                 one would silently win, so neither is loaded."
            ),
            Self::Datastore { tenant, detail } => write!(f, "tenant {tenant:?}: {detail}"),
            Self::Bot { bot, detail } => write!(f, "bot {bot:?}: {detail}"),
        }
    }
}

impl std::error::Error for TenantError {}

/// One tenant: the base config with `<dir>/<id>.toml` laid over it.
pub(crate) fn load_one(base_text: &str, root: &Path, id: &str) -> Result<BotConfig, TenantError> {
    let path = root.join(TENANT_DIR).join(format!("{id}.toml"));
    let shown = path.display().to_string();
    let overlay_text = std::fs::read_to_string(&path).map_err(|_| TenantError::Missing {
        tenant: id.to_string(),
        path: shown,
    })?;
    let mut tenant = load_overlay(base_text, &overlay_text, root, id)?;
    resolve_own_flows(&mut tenant.app, root, id)?;
    Ok(tenant)
}

/// One tenant from an overlay already in hand: [`load_one`] after the read,
/// and what the settings page runs on an overlay before it writes it.
///
/// The company's own flows (`tenants/<id>/flows/`) are not looked at here, only in [`load_one`]:
/// a company whose flows keep it from starting can still have its settings saved, and startup is
/// where it is refused (owner, 2 Dec 2026, flow-switching plan FS-1).
pub(crate) fn load_overlay(
    base_text: &str,
    overlay_text: &str,
    root: &Path,
    id: &str,
) -> Result<BotConfig, TenantError> {
    let shown = root
        .join(TENANT_DIR)
        .join(format!("{id}.toml"))
        .display()
        .to_string();
    let mut app = overlay(base_text, overlay_text, id, &shown)?;
    // Whichever level asked for the persona is the level whose own `[persona] text` gets to
    // override it.
    let asked = if names_a_library_persona(overlay_text) {
        overlay_text
    } else {
        base_text
    };
    resolve_library(&mut app, writes_its_own_persona(asked), root, None, id)?;
    app.datastore = resolve_datastore(base_text, Some(overlay_text), id)?;
    Ok(BotConfig {
        id: id.to_string(),
        whatsapp_numbers: own_number(&app),
        web: true,
        app,
    })
}

/// A `[[bots]]` entry's `model` over config.toml's `[llm]` (single-company plan, S5b).
///
/// It replaces `[llm.emitter] model`, so the summarizer follows it unless `[llm.summarizer]`
/// names its own. A `provider:` prefix naming another provider than config.toml's emitter
/// resolves to also clears what belongs to the provider left behind, as `NS_PROVIDER` does: the
/// emitter's `base_url`, `api_key_env` and shape, and the same of a summarizer that follows it.
/// The prefix then picks the endpoint and the key variable.
// shortcut: a bot's model keeps config.toml's emitter shape; upgrade when two bots need different shapes.
pub(crate) fn apply_bot_model(llm: &mut crate::config::LlmConfig, model: &str) {
    if let (Some(wanted), _) = nsllm::provider::split_model(model) {
        let current = llm
            .role(crate::config::Role::Emitter)
            .ok()
            .and_then(|t| nsllm::provider::for_base_url(t.base_url_or_default()));
        if !matches!(current, Some(c) if c.name == wanted.name) {
            let follows = llm.summarizer.model.is_none();
            let mut roles = vec![&mut llm.emitter];
            if follows {
                roles.push(&mut llm.summarizer);
            }
            for s in roles {
                s.base_url = None;
                s.api_key_env = None;
                s.reasoning = None;
                s.max_tokens = None;
                s.sampling = None;
                s.thinking = None;
            }
        }
    }
    llm.emitter.model = Some(model.to_string());
}

/// Every bot `config.toml` configures (single-company plan, S3), in the order it lists them.
///
/// No `[[bots]]`, or `bots = []`, is one bot `local` from the file alone, with today's
/// `[evolution]` paths. Otherwise each `[[bots]]` entry is the file with that bot's own fields laid
/// over it: a field left out takes the file's value, `modules` replaces `[library] modules`, and a
/// bot that sets either persona field decides its persona, `persona_text` beating `persona`. Each
/// listed bot gets its own learned and ledger files, `<stem>.<id>.<ext>` of `[evolution]`'s.
///
/// `tenants/` is not looked at.
pub(crate) fn load_bots(base_text: &str, root: &Path) -> Result<Vec<BotConfig>, TenantError> {
    let mut base = AppConfig::parse(base_text).map_err(TenantError::Base)?;
    let bots = std::mem::take(&mut base.bots);
    if bots.is_empty() {
        let id = crate::DEFAULT_BOT;
        resolve_library(&mut base, writes_its_own_persona(base_text), root, None, id)?;
        base.datastore = resolve_datastore(base_text, None, id)?;
        // The implicit bot too learns only from its own sessions (`local/...`; S4).
        base.evolution.session_prefix = Some(format!("{id}/"));
        let whatsapp_numbers = own_number(&base);
        if base.whatsapp.is_some() && whatsapp_numbers.is_empty() {
            return Err(unanswered_whatsapp());
        }
        return Ok(vec![BotConfig {
            id: id.to_string(),
            whatsapp_numbers,
            web: true,
            app: base,
        }]);
    }
    check_bot_numbers(&base, &bots)?;
    for (i, bot) in bots.iter().enumerate() {
        if !valid_library_name(&bot.id) {
            return Err(TenantError::Bot {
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
            return Err(TenantError::Bot {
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
    let datastore = resolve_datastore(base_text, None, &bots[0].id)?;
    let base_keeps_its_persona = writes_its_own_persona(base_text);
    let mut set = Vec::with_capacity(bots.len());
    for (i, bot) in bots.into_iter().enumerate() {
        // `AppConfig` is not `Clone`, so each bot parses the file again.
        // Its `bots` stays the full list, so a reader can tell a listed bot from the implicit one.
        let mut app = AppConfig::parse(base_text).map_err(TenantError::Base)?;
        // A blank `persona_text` is no text, as a blank `[persona] text` is.
        let own_text = bot.persona_text.filter(|t| !t.trim().is_empty());
        let keep_inline = if own_text.is_some() || bot.persona.is_some() {
            if let Some(name) = bot.persona {
                app.library.persona = Some(name);
            }
            match own_text {
                Some(text) => {
                    app.persona.text = text;
                    true
                }
                None => false,
            }
        } else {
            base_keeps_its_persona
        };
        if let Some(flow) = bot.flow {
            app.library.flow = Some(flow);
        }
        if let Some(rest) = bot.rest_flow {
            app.library.rest_flow = Some(rest);
        }
        if let Some(modules) = bot.modules {
            app.library.modules = modules;
        }
        // S5b: the bot's own model; config.toml's `[llm]` is kept for what every bot shares.
        if let Some(model) = bot
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            let shared = app.llm.clone();
            apply_bot_model(&mut app.llm, model);
            app.shared_llm = Some(shared);
        }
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
            web: bot.web,
        });
    }
    Ok(set)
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
fn check_bot_numbers(
    base: &AppConfig,
    bots: &[crate::config::BotSection],
) -> Result<(), TenantError> {
    if base
        .whatsapp
        .as_ref()
        .is_some_and(|w| !w.phone_number_id.trim().is_empty())
    {
        return Err(TenantError::Base(
            "[whatsapp] phone_number_id is set beside [[bots]]: list each number under the bot \
             that answers it, as whatsapp_numbers, and leave phone_number_id out"
                .to_string(),
        ));
    }
    let mut claimed: Vec<(&str, &str)> = Vec::new();
    for bot in bots {
        if !bot.whatsapp_numbers.is_empty() && base.whatsapp.is_none() {
            return Err(TenantError::Bot {
                bot: bot.id.clone(),
                detail: "whatsapp_numbers needs a [whatsapp] section in config.toml, which holds \
                         the account's secrets"
                    .to_string(),
            });
        }
        for number in &bot.whatsapp_numbers {
            let number = number.trim();
            if number.is_empty() {
                return Err(TenantError::Bot {
                    bot: bot.id.clone(),
                    detail: "whatsapp_numbers holds a blank number".to_string(),
                });
            }
            if let Some((_, first)) = claimed.iter().find(|(n, _)| *n == number) {
                return Err(TenantError::Bot {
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

/// A `[whatsapp]` section that no number uses: refused rather than opening
/// no webhook in silence, as a missing `phone_number_id` was before S3.
fn unanswered_whatsapp() -> TenantError {
    TenantError::Base(
        "[whatsapp] is set but no number is: give phone_number_id, or with [[bots]] list each \
         number under its bot as whatsapp_numbers"
            .to_string(),
    )
}

/// A listed bot's learned and ledger files: `<stem>.<id>.<ext>` of `[evolution]`'s, so
/// `learned.toml` is `learned.sales.toml`. Derived even for one listed bot, so adding a second
/// does not move the first one's rules; ids are unique ignoring case and hold no `.`, so two bots
/// cannot land on one file.
fn bot_paths(e: &EvolutionSection, id: &str) -> (String, String) {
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

/// DS-7: the company's `[datastore]`, read by `crates/datastore`'s own code
/// (plan Q12) from the base text and the overlay's, laid one over the other by
/// [`datastore_of`]. `None` when neither file has the section.
fn resolve_datastore(
    base_text: &str,
    overlay_text: Option<&str>,
    id: &str,
) -> Result<Option<nsdatastore::DatastoreConfig>, TenantError> {
    let has_section =
        |text: &str| toml::from_str::<toml::Table>(text).is_ok_and(|t| t.contains_key("datastore"));
    if !has_section(base_text) && !overlay_text.is_some_and(has_section) {
        return Ok(None);
    }
    datastore_of(base_text, overlay_text, id)
}

/// The `[datastore]` of the base text with the overlay's laid over it by
/// [`merge`], read by `crates/datastore`'s own code. `None` when neither text
/// has the section. `index_prefix` defaults to `local` for every company.
/// A failure names the company `id`.
pub(crate) fn datastore_of(
    base: &str,
    overlay: Option<&str>,
    id: &str,
) -> Result<Option<nsdatastore::DatastoreConfig>, TenantError> {
    let fail = |detail: String| TenantError::Datastore {
        tenant: id.to_string(),
        detail,
    };
    let section_of = |text: &str, what: &str| -> Result<Option<toml::Value>, TenantError> {
        let mut whole: toml::Table = toml::from_str(text)
            .map_err(|e: toml::de::Error| fail(format!("{what}: {}", e.message())))?;
        Ok(whole.remove("datastore"))
    };
    let mut merged = section_of(base, "config")?;
    let over = match overlay {
        Some(text) => section_of(text, "tenant overlay")?,
        None => None,
    };
    if let Some(over) = over {
        match &mut merged {
            Some(slot) => merge(slot, over),
            None => merged = Some(over),
        }
    }
    let Some(section) = merged else {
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
/// asked for the reference: a company that wrote its own `[persona] text`
/// gets it, and a base that wrote both gets its own too. The test is never
/// the *merged* text, because the merged text is usually the base's and
/// treating that as an override would mean a library persona could never
/// reach anybody at all.
///
/// **The modules.** A union, not a replacement. The components a company
/// writes inline stay, and each named module adds its own; a module naming a
/// tool the company already defines is left out rather than registered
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
) -> Result<(), TenantError> {
    if let Some(name) = app.library.persona.clone() {
        if !valid_library_name(&name) {
            return Err(TenantError::BadLibraryName {
                tenant: id.to_string(),
                kind: "persona",
                name,
            });
        }
        let path = root.join(PERSONA_DIR).join(format!("{name}.md"));
        let prose =
            std::fs::read_to_string(&path).map_err(|_| TenantError::MissingFromLibrary {
                tenant: id.to_string(),
                kind: "persona",
                name: name.clone(),
                path: path.display().to_string(),
            })?;
        if !keep_inline_persona {
            app.persona.text = prose.trim().to_string();
        }
    }
    // Which module brought each tool, so a collision between two of them
    // can name both. Tools the company wrote inline are not in here: losing
    // to those is the documented rule, not a mistake.
    let mut brought_by: Vec<(String, String)> = Vec::new();
    for name in app.library.modules.clone() {
        if !valid_library_name(&name) {
            return Err(TenantError::BadLibraryName {
                tenant: id.to_string(),
                kind: "module",
                name,
            });
        }
        let path = root.join(MODULE_DIR).join(format!("{name}.toml"));
        let text = std::fs::read_to_string(&path).map_err(|_| TenantError::MissingFromLibrary {
            tenant: id.to_string(),
            kind: "module",
            name: name.clone(),
            path: path.display().to_string(),
        })?;
        let module: ModuleFile =
            toml::from_str(&text).map_err(|e| TenantError::MalformedModule {
                tenant: id.to_string(),
                name: name.clone(),
                path: path.display().to_string(),
                detail: e.to_string(),
            })?;
        if module.http_components.is_empty() {
            return Err(TenantError::MalformedModule {
                tenant: id.to_string(),
                name: name.clone(),
                path: path.display().to_string(),
                detail: "there are no [[http_component]] entries in it, so naming it \
                         registers nothing"
                    .to_string(),
            });
        }
        for component in module.http_components {
            if let Some((_, first)) = brought_by.iter().find(|(tool, _)| tool == &component.name) {
                return Err(TenantError::ModuleToolClash {
                    tenant: id.to_string(),
                    tool: component.name.clone(),
                    a: first.clone(),
                    b: name.clone(),
                });
            }
            brought_by.push((component.name.clone(), name.clone()));
            // A tool the company defines for itself stays its own: the
            // module adds what is missing rather than replacing what is
            // there, and assembly would refuse the pair anyway.
            if !app.http_components.iter().any(|c| c.name == component.name) {
                app.http_components.push(component);
            }
        }
    }
    if let Some(name) = app.library.flow.clone() {
        if !valid_library_name(&name) {
            return Err(TenantError::BadLibraryName {
                tenant: id.to_string(),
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
                return Err(TenantError::MalformedFlow {
                    tenant: id.to_string(),
                    name,
                    detail,
                })
            }
            Ok(None) => {
                return Err(TenantError::MissingFromLibrary {
                    tenant: id.to_string(),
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

/// The flow, or the company refused with every error `validate` finds in it.
fn validated(
    flow: nscore::flow::FlowDef,
    tenant: &str,
    name: String,
) -> Result<nscore::flow::FlowDef, TenantError> {
    let errors = flow.validate();
    if errors.is_empty() {
        return Ok(flow);
    }
    let detail = errors
        .iter()
        .map(|e| e.to_string())
        .collect::<Vec<_>>()
        .join("; ");
    Err(TenantError::MalformedFlow {
        tenant: tenant.to_string(),
        name,
        detail,
    })
}

/// The company's own flows, in `tenants/<id>/flows/` (flow-switching plan, D1). One runs on every
/// turn, as a `[library] flow` does. More than one needs the flow classifier, which is not built
/// yet, so the company is refused by name rather than started on a flow picked for it (D5).
// shortcut: at most one own flow per company, until FS-5 of docs/plans/2026-12-02-flow-switching.md
// switches between them.
fn resolve_own_flows(app: &mut AppConfig, root: &Path, id: &str) -> Result<(), TenantError> {
    let own_root = company_flow_root(root, id);
    let refuse = |detail: String| TenantError::CompanyFlows {
        tenant: id.to_string(),
        detail,
    };
    // The newest version of each flow, without the disabled ones: those are kept, not run (D2).
    let mut own = Vec::new();
    for summary in crate::flowlib::list(&own_root).map_err(refuse)? {
        match crate::flowlib::load(&own_root, &summary.id, None) {
            Ok(Some(flow)) if !flow.disabled => own.push(flow),
            Ok(_) => {}
            Err(detail) => {
                return Err(TenantError::MalformedFlow {
                    tenant: id.to_string(),
                    name: summary.id,
                    detail,
                })
            }
        }
    }
    if own.is_empty() {
        return Ok(());
    }
    let folder = own_root
        .join(crate::flowlib::FLOW_DIR)
        .display()
        .to_string();
    let names = own
        .iter()
        .map(|f| f.id.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    if let Some(shared) = &app.library.flow {
        return Err(refuse(format!(
            "[library] flow names the shared flow {shared:?}, and {folder} holds flows of its own \
             ({names}). Only one can run: take the [library] flow line out, or remove the folder."
        )));
    }
    if own.len() > 1 {
        return Err(refuse(format!(
            "{folder} holds {} flows ({names}). Until flow switching is built \
             (docs/plans/2026-12-02-flow-switching.md), a company runs at most one: delete the others \
             or move them out.",
            own.len()
        )));
    }
    if let Some(flow) = own.pop() {
        let name = flow.id.clone();
        app.resolved_flow = Some(validated(flow, id, name)?);
    }
    Ok(())
}

/// Where a company's own files beyond its overlay live: `tenants/<id>/`. Its flows are in
/// `tenants/<id>/flows/`, laid out as the shared `flows/` is.
pub(crate) fn company_flow_root(root: &Path, id: &str) -> std::path::PathBuf {
    root.join(TENANT_DIR).join(id)
}

/// A company's config, the base with its overlay laid over it, without resolving its library. The
/// flow editor's test chat reads its model from this, so a company whose flows stop it from
/// starting can still be tried.
pub(crate) fn company_config(
    base_text: &str,
    root: &Path,
    id: &str,
) -> Result<AppConfig, TenantError> {
    if !valid_library_name(id) {
        return Err(TenantError::BadLibraryName {
            tenant: id.to_string(),
            kind: "company",
            name: id.to_string(),
        });
    }
    let path = root.join(TENANT_DIR).join(format!("{id}.toml"));
    let shown = path.display().to_string();
    let overlay_text = std::fs::read_to_string(&path).map_err(|_| TenantError::Missing {
        tenant: id.to_string(),
        path: shown.clone(),
    })?;
    overlay(base_text, &overlay_text, id, &shown)
}

/// Whether this text is a module file, and how many components it holds.
///
/// The settings page writes library files, and a module that does not parse
/// would be refused at the next start rather than at the save — which is the
/// failure mode the whole "every save must load" rule exists to prevent.
pub(crate) fn check_module(text: &str) -> Result<usize, String> {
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

/// Whether this overlay writes a persona of its own, as opposed to
/// inheriting the base's. Read off the overlay's own text for the reason in
/// [`resolve_library`].
fn writes_its_own_persona(text: &str) -> bool {
    reads(text, "persona", "text")
        .and_then(|v| v.as_str().map(|t| !t.trim().is_empty()))
        .unwrap_or(false)
}

/// Whether this level is the one that named a library persona.
fn names_a_library_persona(text: &str) -> bool {
    reads(text, "library", "persona").is_some()
}

fn reads(text: &str, table: &str, key: &str) -> Option<toml::Value> {
    toml::from_str::<toml::Value>(text)
        .ok()?
        .get(table)?
        .get(key)
        .cloned()
}

/// The merge itself.
///
/// **Rule.** A key absent from the overlay keeps the base's value; a key
/// present in the overlay replaces it. Tables merge key by key, recursively,
/// so `[llm.emitter] model = ...` leaves the base's `[llm] base_url` alone.
/// Every other value, arrays included, replaces wholesale: a tenant's
/// `[[http_component]]` list is the tools that company has, not the shared
/// list with more appended, and there is no way to remove an inherited
/// element from a list you can only add to.
fn overlay(
    base_text: &str,
    overlay_text: &str,
    id: &str,
    shown: &str,
) -> Result<AppConfig, TenantError> {
    let mut merged: toml::Value =
        toml::from_str(base_text).map_err(|e| TenantError::Base(e.to_string()))?;
    let over: toml::Value = toml::from_str(overlay_text).map_err(|e| TenantError::Malformed {
        tenant: id.to_string(),
        path: shown.to_string(),
        detail: e.to_string(),
    })?;
    for key in PROCESS_OWNED {
        if holds(&over, key) {
            return Err(TenantError::ProcessOwned {
                tenant: id.to_string(),
                path: shown.to_string(),
                key: key.to_string(),
            });
        }
    }
    merge(&mut merged, over);
    merged
        .try_into()
        .map_err(|e: toml::de::Error| TenantError::Malformed {
            tenant: id.to_string(),
            path: shown.to_string(),
            detail: e.to_string(),
        })
}

/// Whether a dotted path is set in this document at all.
fn holds(value: &toml::Value, dotted: &str) -> bool {
    let mut cur = value;
    for part in dotted.split('.') {
        match cur.get(part) {
            Some(next) => cur = next,
            None => return false,
        }
    }
    true
}

/// Tables key by key; everything else replaces.
fn merge(base: &mut toml::Value, over: toml::Value) {
    match (base, over) {
        (toml::Value::Table(b), toml::Value::Table(o)) => {
            for (k, v) in o {
                match b.get_mut(&k) {
                    Some(slot) => merge(slot, v),
                    None => {
                        b.insert(k, v);
                    }
                }
            }
        }
        (slot, v) => *slot = v,
    }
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

    /// Write a tenant set under a scratch root and hand back the root.
    fn tenants(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join(TENANT_DIR)).expect("tenants dir");
        for (id, text) in files {
            std::fs::write(dir.path().join(TENANT_DIR).join(format!("{id}.toml")), text)
                .expect("overlay");
        }
        dir
    }

    /// `base` with one `[[bots]]` entry per `(id, the entry's other lines)`.
    fn with_bots(base: &str, bots: &[(&str, &str)]) -> String {
        let mut text = base.to_string();
        for (id, rest) in bots {
            text.push_str(&format!("\n[[bots]]\nid = \"{id}\"\n{rest}\n"));
        }
        text
    }

    /// Put a file in the shared library beside `tenants/`.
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

    /// T3.2 and D5. Two companies name one persona and get the same words;
    /// the one that wrote its own gets its own, and the reference is simply
    /// not used.
    #[test]
    fn a_company_can_use_a_shared_persona_and_override_it() {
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
    fn a_company_flow_is_loaded_into_its_config() {
        let root = tempfile::tempdir().expect("tempdir");
        crate::flowlib::put(root.path(), &a_flow(1, &[])).expect("v1");
        crate::flowlib::put(root.path(), &a_flow(2, &[])).expect("v2");
        let set = load_bots(&with_flow("trip"), root.path())
            .expect("the base loads")
            .remove(0);
        let flow = set.app.resolved_flow.expect("the flow is resolved");
        assert_eq!(flow.version, 2, "the newest version runs");
    }

    /// Chunk 5. A flow named but not on disk stops the company, as a missing persona does.
    #[test]
    fn a_missing_flow_stops_the_company() {
        let root = tempfile::tempdir().expect("tempdir");
        let err = load_bots(&with_flow("nope"), root.path())
            .err()
            .expect("a missing flow is refused");
        assert!(
            matches!(err, TenantError::MissingFromLibrary { kind: "flow", .. }),
            "got {err}"
        );
    }

    /// Chunk 5. A flow that fails `validate` stops the company and the detail names the problem.
    #[test]
    fn an_invalid_flow_stops_the_company_with_its_errors() {
        let root = tempfile::tempdir().expect("tempdir");
        crate::flowlib::put(root.path(), &a_flow(1, &["ghost"])).expect("v1");
        let err = load_bots(&with_flow("trip"), root.path())
            .err()
            .expect("an invalid flow is refused");
        match err {
            TenantError::MalformedFlow { detail, .. } => {
                assert!(detail.contains("ghost"), "detail was {detail:?}")
            }
            other => panic!("expected MalformedFlow, got {other}"),
        }
    }

    /// Chunk 5. A company that names no flow has none.
    #[test]
    fn no_flow_named_means_none() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = load_bots(BASE, root.path())
            .expect("the base loads")
            .remove(0);
        assert!(set.app.resolved_flow.is_none());
    }

    /// A flow named `id`, with no roles, for the company-folder tests.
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
            "another company's folder is not beta's"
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

    /// FS-1 (D5). Two flows and no classifier yet: the company does not start, and the message names it.
    #[test]
    fn a_company_with_two_flows_does_not_start_yet() {
        let root = tenants(&[("acme", "")]);
        let acme = company_flow_root(root.path(), "acme");
        crate::flowlib::put(&acme, &named_flow("orders", 1)).expect("orders");
        crate::flowlib::put(&acme, &named_flow("returns", 1)).expect("returns");
        let err = load_one(BASE, root.path(), "acme")
            .err()
            .expect("two flows are refused");
        let text = err.to_string();
        assert!(
            text.contains("acme") && text.contains("orders") && text.contains("returns"),
            "got {text}"
        );
    }

    /// FS-3 (D2). A disabled flow is kept on disk and not run, so it does not count towards D5.
    #[test]
    fn a_disabled_flow_does_not_count() {
        let root = tenants(&[("acme", "")]);
        let acme = company_flow_root(root.path(), "acme");
        crate::flowlib::put(&acme, &named_flow("orders", 1)).expect("orders");
        let mut off = named_flow("returns", 1);
        off.disabled = true;
        crate::flowlib::put(&acme, &off).expect("returns, disabled");
        let set = [load_one(BASE, root.path(), "acme").expect("one flow runs")];
        let flow = set[0].app.resolved_flow.as_ref().expect("orders runs");
        assert_eq!(flow.id, "orders");
    }

    /// FS-1. A shared `[library] flow` and flows of its own: refused, since only one can run.
    #[test]
    fn a_shared_flow_and_an_own_flow_are_refused_together() {
        let root = tenants(&[("acme", "[library]\nflow = \"trip\"\n")]);
        crate::flowlib::put(root.path(), &a_flow(1, &[])).expect("shared trip");
        let acme = company_flow_root(root.path(), "acme");
        crate::flowlib::put(&acme, &named_flow("orders", 1)).expect("own orders");
        let err = load_one(BASE, root.path(), "acme")
            .err()
            .expect("both are refused");
        let text = err.to_string();
        assert!(
            text.contains("trip") && text.contains("orders"),
            "got {text}"
        );
    }

    /// FS-1. The model a company runs on is the base with its overlay, even when its flows would stop it.
    #[test]
    fn a_company_config_without_its_library() {
        let root = tenants(&[("acme", "[llm.emitter]\nmodel = \"acme-model\"\n")]);
        let acme = company_flow_root(root.path(), "acme");
        crate::flowlib::put(&acme, &named_flow("orders", 1)).expect("orders");
        crate::flowlib::put(&acme, &named_flow("returns", 1)).expect("returns");
        let app = company_config(BASE, root.path(), "acme").expect("the config merges");
        let target = app
            .llm
            .role(crate::config::Role::Emitter)
            .expect("an emitter");
        assert_eq!(target.model, "acme-model");
        assert!(
            company_config(BASE, root.path(), "nobody").is_err(),
            "no overlay, no company"
        );
    }

    /// D5. Modules add; they do not replace. A company keeps the components
    /// it wrote and gains the ones it named.
    #[test]
    fn modules_from_the_library_and_the_overlay_are_one_set() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(
            &format!(
                "{BASE}{}",
                a_component("its_own", "written into the overlay")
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

    /// A module that names a tool the company already defines does not
    /// register it twice — assembly refuses two tools on one name, and the
    /// message would be about the harness rather than about the module.
    #[test]
    fn a_module_does_not_shadow_a_tool_the_company_already_has() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(
            &format!("{BASE}{}", a_component("place_order", "the company's own")),
            &[("acme", "modules = [\"orders\"]")],
        );
        library(root.path(), MODULE_DIR, "orders", &a_module("place_order"));
        let set = load_bots(&config, root.path()).expect("the set loads");

        assert_eq!(set[0].app.http_components.len(), 1);
        assert_eq!(
            set[0].app.http_components[0].description,
            "the company's own"
        );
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
    /// prompt the company sends — and hand it back to whoever chats with it.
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
    /// a missing module: the company simply does not have the tools it was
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

    /// The CLI and every one-shot subcommand take the no-`tenants/` path.
    /// A deployment that names a shared persona there means it, and the
    /// reference is resolved and refused exactly as it would be for a
    /// company — skipping it because there was no tenant directory would be
    /// the silent failure with nobody to blame it on.
    #[test]
    fn a_deployment_with_no_tenants_directory_still_gets_its_library() {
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
    /// gets its own; a company that inherits that reference and writes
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
    /// nothing downstream narrows anything by them — a company with a group
    /// naming one module still has every tool it had, because the
    /// enforcement seam is a filter over the registered tool set inside the
    /// turn loop, and it does not exist yet.
    #[test]
    fn groups_are_stored_and_change_nothing_about_the_tools() {
        let root = tempfile::tempdir().expect("tempdir");
        let config = with_bots(
            &format!(
                "{BASE}[groups]\nagents = [\"orders\"]\nreadonly = []\n{}",
                a_component("its_own", "written into the overlay")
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

    /// The CLI invariant: no `tenants/` directory is one tenant called
    /// `local`, the base config alone, every default today's.
    #[test]
    fn no_tenants_directory_means_one_tenant_with_todays_defaults() {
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

    /// The merge rule, in the direction that matters: what the overlay does
    /// not mention it inherits, and a table it does mention keeps the base's
    /// other keys.
    #[test]
    fn an_absent_overlay_key_keeps_the_base_value() {
        let root = tenants(&[(
            "acme",
            "[persona]\ntext = \"acme's own persona\"\n[store]\npath = \"ns-acme.sqlite\"\n",
        )]);
        let set = [load_one(BASE, root.path(), "acme").expect("one overlay")];
        assert_eq!(set.len(), 1);
        let t = &set[0];
        assert_eq!(t.id, "acme");
        // Present: replaced.
        assert_eq!(t.app.persona.text, "acme's own persona");
        assert_eq!(t.app.store.path, "ns-acme.sqlite");
        // Absent: the base's, not the serde default.
        assert_eq!(t.app.memory.window_turns, 7);
        assert_eq!(
            t.app.llm.base_url.as_deref(),
            Some("https://shared.example")
        );
    }

    /// A tenant named with no overlay is refused, with the tenant and the
    /// file in the message. Silently falling back to the base config would
    /// run that company on another company's persona and store.
    #[test]
    fn a_missing_tenant_overlay_is_refused_by_name() {
        let root = tenants(&[]);
        let err = match load_one(BASE, root.path(), "acme") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a missing overlay must be refused"),
        };
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("acme.toml"), "{err}");
    }

    /// The same for an overlay that is there and will not load, in both
    /// senses: not TOML at all, and TOML of the wrong shape.
    #[test]
    fn a_malformed_tenant_overlay_is_refused_by_name() {
        let root = tenants(&[("acme", "[persona\ntext = \"unclosed table header\"")]);
        let err = match load_one(BASE, root.path(), "acme") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("unparseable TOML must be refused"),
        };
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("acme.toml"), "{err}");

        let root = tenants(&[("beta", "[memory]\nwindow_turns = \"seven\"\n")]);
        let err = match load_one(BASE, root.path(), "beta") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a wrongly typed key must be refused"),
        };
        assert!(err.contains("beta"), "{err}");
        assert!(err.contains("beta.toml"), "{err}");
        assert!(err.contains("window_turns"), "{err}");
    }

    /// What the process owns, an overlay may not move: a tenant that could
    /// name the listen address could take the shard's other tenants off the
    /// air, and `[models]` is this box's service, not this company's.
    #[test]
    fn an_overlay_naming_a_process_owned_key_is_refused() {
        for (key, text) in [
            ("serve.listen", "[serve]\nlisten = \"0.0.0.0:9999\"\n"),
            ("models", "[models]\nenabled = true\n"),
            ("serve.token_env", "[serve]\ntoken_env = \"ACME_TOKEN\"\n"),
            ("serve.auth", "[serve]\nauth = \"shared\"\n"),
            (
                "serve.hello_timeout_ms",
                "[serve]\nhello_timeout_ms = 60000\n",
            ),
        ] {
            let root = tenants(&[("acme", text)]);
            let err = match load_one(BASE, root.path(), "acme") {
                Err(e) => e.to_string(),
                Ok(_) => panic!("{key} is not overlayable"),
            };
            assert!(err.contains("acme"), "{err}");
            assert!(err.contains(key), "{err}");
        }
    }

    /// Plan A6, the one worth naming on its own. `serve.token_env` is the
    /// variable the *listener* reads: an overlay that could point it
    /// somewhere else would choose the token every other company's clients
    /// must present. `[auth]` is the other side of the same line — the keys
    /// that say who a caller is are the company's, and are overlayable.
    #[test]
    fn an_overlay_naming_serve_token_env_is_refused() {
        let root = tenants(&[("acme", "[serve]\ntoken_env = \"ACME_TOKEN\"\n")]);
        let err = match load_one(BASE, root.path(), "acme") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a tenant may not name the listener's token"),
        };
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("serve.token_env"), "{err}");

        let root = tenants(&[(
            "acme",
            "[store]\npath = \"ns-acme.sqlite\"\n\
             [auth]\nsigning_key_envs = [\"ACME_SIGNING_KEY\"]\niat_floor = 1700000000\n",
        )]);
        let set = [load_one(BASE, root.path(), "acme").expect("[auth] is the company's")];
        assert_eq!(set[0].app.auth.signing_key_envs, ["ACME_SIGNING_KEY"]);
        assert_eq!(set[0].app.auth.iat_floor, 1_700_000_000);
    }

    /// Plan B6. A company sets how many turns *it* runs at once; the ceiling
    /// for the whole shard is the process's, and an overlay that could raise
    /// it would spend every other company's concurrency.
    #[test]
    fn an_overlay_naming_the_shard_cap_is_refused() {
        let root = tenants(&[(
            "acme",
            "[engine]\nmax_iterations = 5\nmax_emit_retries = 3\nshard_worker_slots = 512\n",
        )]);
        let err = match load_one(BASE, root.path(), "acme") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a tenant may not set the shard's ceiling"),
        };
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("engine.shard_worker_slots"), "{err}");

        // Its own slots, both knobs, stay the company's to set.
        let root = tenants(&[(
            "acme",
            "[store]\npath = \"ns-acme.sqlite\"\n\
             [engine]\nmax_iterations = 5\nmax_emit_retries = 3\n\
             worker_slots = 2\nserve_worker_slots = 7\n",
        )]);
        let set = [load_one(BASE, root.path(), "acme").expect("its own slots are overlayable")];
        assert_eq!(set[0].app.engine.slots_for(false).unwrap(), 2);
        assert_eq!(set[0].app.engine.slots_for(true).unwrap(), 7);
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
    fn a_datastore_section_in_the_base_is_read_with_the_company_id_as_its_prefix() {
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
    fn the_tenant_overlay_wins_over_the_base_datastore() {
        let root = tenants(&[
            (
                "acme",
                "[datastore]\nindex_prefix = \"acme_shop\"\nkeep_sold_days = 3\n\
                 [datastore.source]\norder_lines = true\n",
            ),
            ("beta", "[persona]\ntext = \"beta\"\n"),
        ]);
        // One at a time: the two share the base's store path, which the set
        // refuses and which is not what this test is about.
        let base = format!("{BASE}{DATASTORE}");
        let set = [
            load_one(&base, root.path(), "acme").expect("acme loads"),
            load_one(&base, root.path(), "beta").expect("beta loads"),
        ];
        let acme = set[0].app.datastore.as_ref().expect("acme's");
        assert_eq!(acme.index_prefix.as_str(), "acme_shop");
        assert_eq!(acme.keep_sold_days, 3);
        // Absent from the overlay: the base's.
        assert_eq!(acme.url, "http://127.0.0.1:7700");
        let nsdatastore::SourceConfig::PrestaShop(source) = &acme.source;
        assert_eq!(source.order_lines(), nsdatastore::OrderLines::On);
        // A company with nothing to say about it gets the base's, on the default prefix.
        let beta = set[1].app.datastore.as_ref().expect("beta's");
        assert_eq!(beta.index_prefix.as_str(), "local");
        assert_eq!(beta.keep_sold_days, 7);
    }

    #[test]
    fn a_datastore_only_in_one_overlay_reaches_that_company_alone() {
        let root = tenants(&[
            ("acme", DATASTORE),
            ("beta", "[persona]\ntext = \"beta\"\n"),
        ]);
        let set = [
            load_one(BASE, root.path(), "acme").expect("acme loads"),
            load_one(BASE, root.path(), "beta").expect("beta loads"),
        ];
        assert_eq!(
            set[0]
                .app
                .datastore
                .as_ref()
                .map(|d| d.index_prefix.as_str()),
            Some("local")
        );
        assert!(set[1].app.datastore.is_none());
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
    fn a_datastore_section_that_does_not_check_stops_the_company_by_name() {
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
                 session_salt_env = \"L\"\n"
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

    /// A `[whatsapp]` section that no number uses would open no webhook and
    /// say nothing; refused, with `[[bots]]` and without.
    #[test]
    fn a_whatsapp_section_with_no_number_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wa = "[whatsapp]\naccess_token_env = \"T\"\napp_secret_env = \"S\"\n\
                  session_salt_env = \"L\"\n";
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

    /// S5b: what every bot shares stays on config.toml's account whatever a bot names: the
    /// store's hosted encoder and the judge read `shared_llm()`. The first bot being the one on
    /// another provider changes nothing, and neither does the order.
    #[test]
    fn a_bot_s_model_leaves_the_store_and_encoder_on_shared_llm() {
        let dir = tempfile::tempdir().expect("tempdir");
        let text = |first: &str, second: &str| {
            format!(
                "{MODEL_BASE}[llm]\nprovider = \"openrouter\"\n\
                 [llm.emitter]\nmodel = \"shop/default\"\napi_key_env = \"SHOP_KEY\"\n\
                 [recall]\nencoder = \"remote\"\nembed_model = \"shop/embed\"\n\
                 rerank_model = \"shop/rerank\"\n\
                 {first}{second}"
            )
        };
        let mistral = "[[bots]]\nid = \"returns\"\nmodel = \"mistral:mistral-small-latest\"\n";
        let plain = "[[bots]]\nid = \"plain\"\n";
        for order in [text(mistral, plain), text(plain, mistral)] {
            let bots = load_bots(&order, dir.path()).expect("loads");
            for bot in &bots {
                let shared = bot
                    .app
                    .shared_llm()
                    .role(crate::config::Role::Emitter)
                    .expect("resolves");
                assert_eq!(shared.model, "shop/default", "{}", bot.id);
                assert_eq!(shared.api_key_env, "SHOP_KEY", "{}", bot.id);
                assert!(
                    !shared.base_url_or_default().contains("mistral"),
                    "{}: {}",
                    bot.id,
                    shared.base_url_or_default()
                );
                // The encoder itself asks for config.toml's key variable (unset here).
                let refused = crate::models::remote_encoder(&bot.app)
                    .err()
                    .expect("no key in the test environment");
                assert!(refused.contains("SHOP_KEY"), "{}: {refused}", bot.id);
            }
        }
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
}
