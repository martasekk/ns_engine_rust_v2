//! Which running bots a change to the files touches (one-process plan 3a, review M4).
//!
//! Two loaded [`BotConfig`]s are compared by value: `load_bots` reads the persona, the modules
//! and the named flow into the config, so an edit to any of those files shows here without a
//! file list. The learned-rules file is not part of the config value, so an evolution pass never
//! changes its own bot (hazard 2).
//!
//! What a rebuilt engine picks up is a change of that bot ([`bot_diff`]). What the process binds
//! or opens once is reported by [`needs_restart`] and never as every bot changed. The platform
//! sections (`[whatsapp]`, `[telegram]`, the `[http]` keys serve's watch applies) are in neither.

use crate::bots::BotConfig;
use crate::config::{AppConfig, EngineSection, HttpSection, LibrarySection, LlmConfig};
use crate::config::{AuthMode, MemorySection, Role, RoleSection};
use std::hash::{Hash, Hasher};

/// A bot's id at the new boundaries (Q7): the rest of the code keeps `String` ids for now.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BotId(String);

impl BotId {
    /// The id as given; `load_bots` has already checked its shape.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The id as text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for BotId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The bots to start, rebuild and stop to go from the running set to the wanted one.
#[derive(Clone, PartialEq, Default)]
pub struct BotDiff {
    /// In the wanted set only, in its order.
    pub added: Vec<BotConfig>,
    /// In both and not equal, in the wanted set's order: the wanted config and what differs.
    pub changed: Vec<(BotConfig, Vec<ChangedPart>)>,
    /// In the running set only, in its order.
    pub removed: Vec<BotId>,
}

impl BotDiff {
    /// Whether no bot is added, changed or removed.
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.removed.is_empty()
    }
}

/// One part of a bot that differs between two loads.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChangedPart {
    /// The resolved persona text, or the library persona it is named by.
    Persona,
    /// The resolved flow, or the library flow or rest flow it is named by.
    Flow,
    /// The library modules named, or the components they and the file bring.
    Modules,
    /// The bot's `[llm]` (with its own `model`), apart from the shared account parts.
    Model,
    /// The bot's own provider account: its resolved roles' endpoint and key variable where they
    /// are not Shared's (page plan 3d). A key-only bot's follows Shared's provider.
    Account,
    /// The values of the bot's own key variables, by their [`KeyStamp`].
    Keys,
    /// Whether a web or TCP token may name the bot.
    Web,
    /// Its WhatsApp numbers or its Telegram token variable.
    Platforms,
    /// Another section a rebuilt engine reads, named by its TOML key.
    Other(String),
}

/// A shared section that differs and that the process binds or opens once, so it takes a
/// restart to apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SharedPart {
    /// `[serve]`: the socket's address, auth, token and limits.
    Serve,
    /// `[auth]`: the signing keys the one resolver verifies with.
    Auth,
    /// `[http]` apart from the WhatsApp verification variable and `public_url`, which the watch
    /// applies.
    Http,
    /// `[store]`: the one store, opened at start.
    Store,
    /// `[llm]`'s account: the provider, and the base URLs and key variables of it and its roles.
    Llm,
    /// `[engine] shard_worker_slots`: the turn ceiling across every bot.
    ShardSlots,
    /// `[memory] activation_weight` and `activation_half_life_days`, which the store applies
    /// once.
    MemoryActivation,
    /// `[recall]`, which tunes the store and its encoder.
    Recall,
    /// `[models]`, the local model service the store's encoder uses.
    Models,
    /// `[admin]`: the settings page's socket, bound once at start.
    Admin,
}

impl std::fmt::Display for SharedPart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Serve => "[serve]",
            Self::Auth => "[auth]",
            Self::Http => "[http]",
            Self::Store => "[store]",
            Self::Llm => "[llm] provider, base_url and api_key_env",
            Self::ShardSlots => "[engine] shard_worker_slots",
            Self::MemoryActivation => "[memory] activation_weight and activation_half_life_days",
            Self::Recall => "[recall]",
            Self::Models => "[models]",
            Self::Admin => "[admin]",
        })
    }
}

/// A hash of the values of one bot's own key variables (page plan 3d), so a changed value in
/// `.env` rebuilds that bot. Never stored or shown, and compared within one process only.
/// `load_bots` leaves every bot's at the default, 0; `app` stamps it.
#[derive(Clone, Copy, PartialEq, Eq, Default, Hash)]
pub struct KeyStamp(u64);

impl KeyStamp {
    /// The stamp of `names` with the values `value` reads for them, in the order given. No name
    /// at all is the default stamp, as `load_bots` gives.
    pub fn of(names: &[String], value: &dyn Fn(&str) -> Option<String>) -> Self {
        if names.is_empty() {
            return Self::default();
        }
        let mut hasher = std::hash::DefaultHasher::new();
        for name in names {
            name.hash(&mut hasher);
            value(name).hash(&mut hasher);
        }
        Self(hasher.finish())
    }
}

impl std::fmt::Debug for KeyStamp {
    /// Opaque: a stamp is derived from secrets and is never shown.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("KeyStamp(..)")
    }
}

/// The key variables a set of bots reads, split (page plan 3d): first the shared ones, with the
/// section that takes a restart when one changes (Shared's resolved role keys as
/// [`SharedPart::Llm`], the `[serve]` token or the `[auth]` signing keys); then each bot's own,
/// in the set's order (its resolved role keys that are not shared, empty when it has none).
/// Names are trimmed, blank ones skipped, each listed once; a role that does not resolve names
/// no key.
pub fn key_names(set: &[BotConfig]) -> (SharedKeyNames, OwnKeyNames) {
    let mut shared: Vec<(SharedPart, String)> = Vec::new();
    let mut push = |part: SharedPart, name: &str| {
        let name = name.trim();
        if !name.is_empty() && !shared.iter().any(|(_, known)| known == name) {
            shared.push((part, name.to_string()));
        }
    };
    // Shared's `[llm]`, `[serve]` and `[auth]` are config.toml's, the same in every bot.
    if let Some(first) = set.first() {
        for name in role_keys(file_llm(&first.app)) {
            push(SharedPart::Llm, &name);
        }
        match first.app.serve.auth {
            AuthMode::Shared => push(SharedPart::Serve, &first.app.serve.token_env),
            AuthMode::Jwt => {
                for name in &first.app.auth.signing_key_envs {
                    push(SharedPart::Auth, name);
                }
            }
        }
    }
    let own = set
        .iter()
        .map(|bot| {
            let mut names: Vec<String> = Vec::new();
            for name in role_keys(&bot.app.llm) {
                let name = name.trim();
                if !name.is_empty()
                    && !shared.iter().any(|(_, known)| known == name)
                    && !names.iter().any(|known| known == name)
                {
                    names.push(name.to_string());
                }
            }
            (BotId::new(bot.id.clone()), names)
        })
        .collect();
    (shared, own)
}

/// The shared key variables, each with the section a change of its value restarts.
type SharedKeyNames = Vec<(SharedPart, String)>;

/// Each bot's own key variables, in the set's order.
type OwnKeyNames = Vec<(BotId, Vec<String>)>;

/// The key variables an `[llm]`'s roles resolve to, the ones that resolve.
fn role_keys(llm: &LlmConfig) -> Vec<String> {
    [Role::Emitter, Role::Summarizer]
        .into_iter()
        .filter_map(|role| llm.role(role).ok())
        .map(|target| target.api_key_env)
        .collect()
}

/// What serve does to each bot before it builds, as one function: the `NS_PROVIDER` and
/// `NS_MODEL` overrides, given as values (this crate reads no environment). Run on the wanted
/// set before every diff, so the running and the wanted bots are compared alike.
pub fn normalise(set: &mut [BotConfig], provider: Option<String>, model: Option<String>) {
    for bot in set {
        bot.app.apply_llm_overrides(provider.clone(), model.clone());
    }
}

/// The bots added, changed and removed between `running` and `wanted`, matched by id.
pub fn bot_diff(running: &[BotConfig], wanted: &[BotConfig]) -> BotDiff {
    let mut diff = BotDiff::default();
    for bot in wanted {
        match running.iter().find(|r| r.id == bot.id) {
            None => diff.added.push(bot.clone()),
            Some(old) => {
                let parts = changed_parts(old, bot);
                if !parts.is_empty() {
                    diff.changed.push((bot.clone(), parts));
                }
            }
        }
    }
    diff.removed = running
        .iter()
        .filter(|r| !wanted.iter().any(|w| w.id == r.id))
        .map(|r| BotId::new(r.id.clone()))
        .collect();
    diff
}

/// The shared sections that differ between the process's running config and the wanted one and
/// take a restart to apply, in a fixed order.
pub fn needs_restart(running: &AppConfig, wanted: &AppConfig) -> Vec<SharedPart> {
    let mut parts = Vec::new();
    let mut differs = |part: SharedPart, differ: bool| {
        if differ {
            parts.push(part);
        }
    };
    differs(SharedPart::Serve, running.serve != wanted.serve);
    differs(SharedPart::Auth, running.auth != wanted.auth);
    differs(
        SharedPart::Http,
        http_bound(&running.http) != http_bound(&wanted.http),
    );
    differs(SharedPart::Store, running.store != wanted.store);
    differs(
        SharedPart::Llm,
        llm_account(file_llm(running)) != llm_account(file_llm(wanted)),
    );
    differs(
        SharedPart::ShardSlots,
        running.engine.shard_worker_slots != wanted.engine.shard_worker_slots,
    );
    differs(
        SharedPart::MemoryActivation,
        activation(&running.memory) != activation(&wanted.memory),
    );
    differs(SharedPart::Recall, running.recall != wanted.recall);
    differs(SharedPart::Models, running.models != wanted.models);
    differs(SharedPart::Admin, running.admin != wanted.admin);
    parts
}

/// What differs between two loads of one bot. Every field is named, so a field added later does
/// not compile until it is classed here.
fn changed_parts(old: &BotConfig, new: &BotConfig) -> Vec<ChangedPart> {
    let BotConfig {
        id: _,
        app,
        whatsapp_numbers,
        telegram_token_env,
        web,
        own_keys,
    } = old;
    let mut parts = Parts::default();
    app_parts(app, &new.app, &mut parts);
    parts.add(ChangedPart::Web, *web != new.web);
    parts.add(
        ChangedPart::Platforms,
        *whatsapp_numbers != new.whatsapp_numbers || *telegram_token_env != new.telegram_token_env,
    );
    parts.add(ChangedPart::Keys, *own_keys != new.own_keys);
    parts.0
}

/// The parts of one bot's `AppConfig` that differ.
fn app_parts(old: &AppConfig, new: &AppConfig, parts: &mut Parts) {
    let AppConfig {
        llm,
        engine,
        persona,
        // Shared and opened once: `needs_restart`.
        store: _,
        http_components,
        library,
        templates,
        groups,
        evolution,
        memory,
        router,
        // The store's encoder: `needs_restart`.
        models: _,
        recall: _,
        pointer,
        // Bound once: `needs_restart`.
        serve: _,
        admin: _,
        auth: _,
        http: _,
        // Applied live by serve's watch, from the bot's numbers and token (`Platforms`).
        whatsapp: _,
        telegram: _,
        chat,
        resolved_flow,
        datastore,
        // Every bot's copy holds the whole list; what a bot sets for itself is in its other
        // fields once loaded, and `name` is the page's label only.
        bots: _,
        shared_llm,
    } = old;
    let LibrarySection {
        persona: persona_name,
        modules,
        flow,
        rest_flow,
    } = library;
    parts.add(
        ChangedPart::Persona,
        *persona != new.persona || *persona_name != new.library.persona,
    );
    parts.add(
        ChangedPart::Flow,
        *resolved_flow != new.resolved_flow
            || *flow != new.library.flow
            || *rest_flow != new.library.rest_flow,
    );
    parts.add(
        ChangedPart::Modules,
        *modules != new.library.modules || *http_components != new.http_components,
    );
    parts.add(
        ChangedPart::Model,
        bot_llm(llm) != bot_llm(&new.llm)
            || shared_llm.as_ref().map(bot_llm) != new.shared_llm.as_ref().map(bot_llm),
    );
    parts.add(ChangedPart::Account, own_account(old) != own_account(new));
    let other = |name: &str, differ: bool| (ChangedPart::Other(name.to_string()), differ);
    for (part, differ) in [
        other("engine", bot_engine(engine) != bot_engine(&new.engine)),
        other("templates", *templates != new.templates),
        other("groups", *groups != new.groups),
        other("evolution", *evolution != new.evolution),
        other("memory", bot_memory(memory) != bot_memory(&new.memory)),
        other("router", *router != new.router),
        other("pointer", *pointer != new.pointer),
        other("chat", *chat != new.chat),
        other("datastore", *datastore != new.datastore),
    ] {
        parts.add(part, differ);
    }
}

/// The parts found so far, each once, in the order found.
#[derive(Default)]
struct Parts(Vec<ChangedPart>);

impl Parts {
    fn add(&mut self, part: ChangedPart, differ: bool) {
        if differ && !self.0.contains(&part) {
            self.0.push(part);
        }
    }
}

/// config.toml's `[llm]`, as the process reads it for what every bot shares: kept apart when a
/// bot's own `model` replaced the emitter's.
fn file_llm(app: &AppConfig) -> &LlmConfig {
    app.shared_llm.as_ref().unwrap_or(&app.llm)
}

/// The bot's own account: per role, the endpoint and key variable it resolves to, where they are
/// not those of Shared's same role. A bot without `shared_llm` is on Shared's `[llm]` and has
/// none, so a Shared account change rebuilds only a bot that keeps part of it (a key-only bot
/// follows Shared's provider).
fn own_account(app: &AppConfig) -> Vec<(Role, Option<(String, String)>)> {
    let Some(shared) = &app.shared_llm else {
        return Vec::new();
    };
    let account = |llm: &LlmConfig, role: Role| {
        llm.role(role).ok().map(|target| {
            (
                crate::bots::endpoint(target.base_url_or_default()),
                target.api_key_env,
            )
        })
    };
    [Role::Emitter, Role::Summarizer]
        .into_iter()
        .map(|role| (role, account(&app.llm, role)))
        .filter(|(role, own)| *own != account(shared, *role))
        .collect()
}

/// The account parts of an `[llm]`: the provider, and each base URL and key variable.
fn llm_account(llm: &LlmConfig) -> [Option<&str>; 7] {
    let (emitter, summarizer): (&RoleSection, &RoleSection) = (&llm.emitter, &llm.summarizer);
    [
        llm.provider.as_deref(),
        llm.base_url.as_deref(),
        llm.api_key_env.as_deref(),
        emitter.base_url.as_deref(),
        emitter.api_key_env.as_deref(),
        summarizer.base_url.as_deref(),
        summarizer.api_key_env.as_deref(),
    ]
}

/// An `[llm]` without its account parts, which `needs_restart` reports. A bot's own `model` is
/// in `emitter.model`, so a change to it is still seen when it moves the bot to another provider.
fn bot_llm(llm: &LlmConfig) -> LlmConfig {
    let mut llm = llm.clone();
    llm.provider = None;
    llm.base_url = None;
    llm.api_key_env = None;
    for role in [&mut llm.emitter, &mut llm.summarizer] {
        role.base_url = None;
        role.api_key_env = None;
    }
    llm
}

/// `[engine]` without the shard's turn ceiling, which `needs_restart` reports.
fn bot_engine(engine: &EngineSection) -> EngineSection {
    EngineSection {
        shard_worker_slots: 0,
        ..engine.clone()
    }
}

/// The two `[memory]` knobs the store applies once.
fn activation(memory: &MemorySection) -> (f32, f32) {
    (memory.activation_weight, memory.activation_half_life_days)
}

/// `[memory]` without the knobs the store applies once, which `needs_restart` reports.
fn bot_memory(memory: &MemorySection) -> MemorySection {
    MemorySection {
        activation_weight: 0.0,
        activation_half_life_days: 0.0,
        ..memory.clone()
    }
}

/// `[http]` without the two keys serve's watch applies live (the WhatsApp verification variable
/// and `public_url`, Telegram's webhook address).
fn http_bound(http: &HttpSection) -> HttpSection {
    HttpSection {
        whatsapp_verify_token_env: String::new(),
        public_url: String::new(),
        ..http.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bots::load_bots;
    use std::path::Path;

    /// Two bots, each with its own persona, flow and module files.
    const TWO_BOTS: &str = r#"
[store]
path = "ns.sqlite"
[serve]
listen = "127.0.0.1:7400"
[[bots]]
id = "sales"
persona = "sales"
flow = "orders"
modules = ["shop"]
[[bots]]
id = "returns"
persona = "returns"
flow = "refunds"
modules = ["track"]
"#;

    fn module(tool: &str, description: &str) -> String {
        format!(
            "[[http_component]]\nname = \"{tool}\"\ndescription = \"{description}\"\n\
             url = \"https://example.test/{tool}\"\nside_effect = \"Pure\"\n\
             args_schema = {{ type = \"object\" }}\n"
        )
    }

    fn flow(id: &str, version: u32) -> nscore::flow::FlowDef {
        serde_json::from_value(serde_json::json!({
            "id": id, "version": version, "roles": {}, "required_roles": [],
            "actions": [], "fast_path": [], "reply_template": null
        }))
        .expect("test flow")
    }

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("dir");
        std::fs::write(path, text).expect("write");
    }

    /// A folder holding the two bots' library files.
    fn folder() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("tempdir");
        write(root.path(), "personas/sales.md", "Sell kindly.\n");
        write(root.path(), "personas/returns.md", "Refund quickly.\n");
        write(
            root.path(),
            "modules/shop.toml",
            &module("browse", "Browse"),
        );
        write(root.path(), "modules/track.toml", &module("track", "Track"));
        crate::flowlib::put(root.path(), &flow("orders", 1)).expect("orders");
        crate::flowlib::put(root.path(), &flow("refunds", 1)).expect("refunds");
        root
    }

    fn load(root: &Path, text: &str) -> Vec<BotConfig> {
        match load_bots(text, root) {
            Ok(set) => set,
            Err(e) => panic!("the set loads: {e}"),
        }
    }

    /// The changed bots by id, with their parts.
    fn changed(diff: &BotDiff) -> Vec<(String, Vec<ChangedPart>)> {
        diff.changed
            .iter()
            .map(|(bot, parts)| (bot.id.clone(), parts.clone()))
            .collect()
    }

    fn only(id: &str, part: ChangedPart) -> Vec<(String, Vec<ChangedPart>)> {
        vec![(id.to_string(), vec![part])]
    }

    /// M4: the running set is normalised before it builds and the wanted set before the diff,
    /// so an `NS_MODEL`-style override on both sides is no change at all.
    #[test]
    fn a_normalised_set_diffed_against_itself_is_empty() {
        let root = folder();
        let mut running = load(root.path(), TWO_BOTS);
        let mut wanted = load(root.path(), TWO_BOTS);
        let model = Some("llama3.2".to_string());
        normalise(&mut running, None, model.clone());
        normalise(&mut wanted, None, model);
        assert_eq!(
            running[0].app.llm.emitter.model.as_deref(),
            Some("llama3.2")
        );
        assert!(bot_diff(&running, &wanted).is_empty());
    }

    /// Two loads of one folder are equal: no map order, clock or absolute path in the value.
    #[test]
    fn two_loads_of_the_same_folder_are_equal() {
        let root = folder();
        let first = load(root.path(), TWO_BOTS);
        let second = load(root.path(), TWO_BOTS);
        assert!(first == second, "two loads of one folder differ");
    }

    #[test]
    fn a_persona_file_edit_changes_only_that_bot_s_persona() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        write(root.path(), "personas/sales.md", "Sell briskly.\n");
        let diff = bot_diff(&running, &load(root.path(), TWO_BOTS));
        assert_eq!(changed(&diff), only("sales", ChangedPart::Persona));
        assert!(diff.added.is_empty() && diff.removed.is_empty());
    }

    #[test]
    fn a_flow_file_edit_changes_only_that_bot_s_flow() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        crate::flowlib::put(root.path(), &flow("refunds", 2)).expect("v2");
        let diff = bot_diff(&running, &load(root.path(), TWO_BOTS));
        assert_eq!(changed(&diff), only("returns", ChangedPart::Flow));
    }

    #[test]
    fn a_module_file_edit_changes_only_that_bot_s_modules() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        write(
            root.path(),
            "modules/shop.toml",
            &module("browse", "Browse it all"),
        );
        let diff = bot_diff(&running, &load(root.path(), TWO_BOTS));
        assert_eq!(changed(&diff), only("sales", ChangedPart::Modules));
    }

    #[test]
    fn one_bot_s_model_changes_only_that_bot() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        let text = TWO_BOTS.replace(
            "modules = [\"track\"]\n",
            "modules = [\"track\"]\nmodel = \"some-model\"\n",
        );
        let diff = bot_diff(&running, &load(root.path(), &text));
        assert_eq!(changed(&diff), only("returns", ChangedPart::Model));
    }

    /// A bot in the wanted set only is added, one in the running set only is removed, and the
    /// bot in both is untouched, although every bot's copy of `[[bots]]` changed.
    #[test]
    fn a_bot_added_and_a_bot_removed() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        let text = TWO_BOTS.replace("id = \"returns\"", "id = \"billing\"");
        let diff = bot_diff(&running, &load(root.path(), &text));
        let added: Vec<&str> = diff.added.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(added, ["billing"]);
        assert_eq!(diff.removed, [BotId::new("returns")]);
        assert!(diff.changed.is_empty(), "{:?}", changed(&diff));
    }

    #[test]
    fn web_flipped_is_web() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        let text = TWO_BOTS.replace(
            "modules = [\"shop\"]\n",
            "modules = [\"shop\"]\nweb = false\n",
        );
        let diff = bot_diff(&running, &load(root.path(), &text));
        assert_eq!(changed(&diff), only("sales", ChangedPart::Web));
    }

    #[test]
    fn a_number_added_is_platforms() {
        let root = folder();
        let base = format!(
            "{TWO_BOTS}[whatsapp]\naccess_token_env = \"WA_TOKEN\"\napp_secret_env = \"WA_SECRET\"\n"
        )
        .replace(
            "modules = [\"shop\"]\n",
            "modules = [\"shop\"]\nwhatsapp_numbers = [\"111\"]\n",
        );
        let running = load(root.path(), &base);
        let text = base.replace("[\"111\"]", "[\"111\", \"222\"]");
        let diff = bot_diff(&running, &load(root.path(), &text));
        assert_eq!(changed(&diff), only("sales", ChangedPart::Platforms));
    }

    #[test]
    fn equal_configs_need_no_restart() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        let wanted = load(root.path(), TWO_BOTS);
        assert!(needs_restart(&running[0].app, &wanted[0].app).is_empty());
    }

    /// `[serve] listen` and `[store] path` are each named, and neither is a change of any bot.
    #[test]
    fn a_changed_listen_address_or_store_path_needs_a_restart_and_changes_no_bot() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        for (edit, part) in [
            (
                TWO_BOTS.replace("127.0.0.1:7400", "127.0.0.1:7401"),
                SharedPart::Serve,
            ),
            (
                TWO_BOTS.replace("path = \"ns.sqlite\"", "path = \"other.sqlite\""),
                SharedPart::Store,
            ),
        ] {
            let wanted = load(root.path(), &edit);
            assert_eq!(needs_restart(&running[0].app, &wanted[0].app), [part]);
            assert!(bot_diff(&running, &wanted).is_empty(), "{part}");
        }
    }

    /// `[admin] listen` is the page's socket, bound once: named, and no bot's change (C2a).
    #[test]
    fn a_changed_admin_listen_needs_a_restart_and_changes_no_bot() {
        let root = folder();
        let running = load(root.path(), TWO_BOTS);
        let edit = format!("[admin]\nlisten = \"127.0.0.1:7801\"\n{TWO_BOTS}");
        let wanted = load(root.path(), &edit);
        assert_eq!(
            needs_restart(&running[0].app, &wanted[0].app),
            [SharedPart::Admin]
        );
        assert_eq!(SharedPart::Admin.to_string(), "[admin]");
        assert!(bot_diff(&running, &wanted).is_empty());
    }

    // ---- page plan O2: a bot's own settings, account and keys in the diff ----

    /// Shared on OpenRouter with its emitter's key `SHOP_KEY`, a `[memory]` and an `[engine]`.
    const SHARED: &str = "[store]\npath = \"ns.sqlite\"\n\
        [engine]\nmax_iterations = 5\nmax_emit_retries = 3\n\
        [memory]\nwindow_turns = 7\n\
        [llm]\nprovider = \"openrouter\"\n\
        [llm.emitter]\nmodel = \"shop/default\"\napi_key_env = \"SHOP_KEY\"\n";

    /// `SHARED` with these bots, each an id and the rest of its entry.
    fn shared_with(bots: &[(&str, &str)]) -> String {
        let mut text = SHARED.to_string();
        for (id, rest) in bots {
            text.push_str(&format!("\n[[bots]]\nid = \"{id}\"\n{rest}\n"));
        }
        text
    }

    /// O2: a bot's own `[memory]` value changed is that bot's `Other("memory")` alone.
    #[test]
    fn a_bot_s_own_memory_value_is_that_bot_s_memory_only() {
        let root = tempfile::tempdir().expect("tempdir");
        let text = shared_with(&[("sales", "memory.window_turns = 10"), ("returns", "")]);
        let running = load(root.path(), &text);
        let wanted = load(
            root.path(),
            &text.replace("window_turns = 10", "window_turns = 11"),
        );
        assert_eq!(
            changed(&bot_diff(&running, &wanted)),
            only("sales", ChangedPart::Other("memory".to_string()))
        );
        assert!(needs_restart(&running[0].app, &wanted[0].app).is_empty());
    }

    /// O2: a bot's own provider or key variable changed is its `Account` alone, and no restart.
    #[test]
    fn a_bot_s_own_provider_or_key_variable_is_account_and_needs_no_restart() {
        let root = tempfile::tempdir().expect("tempdir");
        let text = shared_with(&[
            (
                "sales",
                "model = \"m-1\"\nllm.provider = \"mistral\"\nllm.api_key_env = \"NS_A\"",
            ),
            ("returns", ""),
        ]);
        let running = load(root.path(), &text);
        for edit in [
            text.replace("\"NS_A\"", "\"NS_B\""),
            text.replace("\"mistral\"", "\"openai\""),
        ] {
            let wanted = load(root.path(), &edit);
            assert_eq!(
                changed(&bot_diff(&running, &wanted)),
                only("sales", ChangedPart::Account),
                "{edit}"
            );
            assert!(needs_restart(&running[0].app, &wanted[0].app).is_empty());
            assert!(needs_restart(&running[1].app, &wanted[1].app).is_empty());
        }
    }

    /// O2 (3d): Shared's provider changed is `SharedPart::Llm`, and rebuilds only the bot that
    /// keeps Shared's provider on a key of its own; a bot on its own provider, one with its own
    /// model and one with nothing of its own are not rebuilt.
    #[test]
    fn shared_s_provider_is_llm_and_rebuilds_only_key_only_bots() {
        let root = tempfile::tempdir().expect("tempdir");
        let text = shared_with(&[
            ("plain", ""),
            ("keyonly", "llm.api_key_env = \"NS_K\""),
            (
                "own",
                "model = \"m-1\"\nllm.provider = \"mistral\"\nllm.api_key_env = \"NS_M\"",
            ),
            ("modelled", "model = \"shop/other\""),
        ]);
        let running = load(root.path(), &text);
        let wanted = load(
            root.path(),
            &text.replace("provider = \"openrouter\"", "provider = \"openai\""),
        );
        for (old, new) in running.iter().zip(&wanted) {
            assert_eq!(
                needs_restart(&old.app, &new.app),
                [SharedPart::Llm],
                "{}",
                old.id
            );
        }
        assert_eq!(
            changed(&bot_diff(&running, &wanted)),
            only("keyonly", ChangedPart::Account)
        );
    }

    /// O2: a different stamp of a bot's own keys is that bot's `Keys` alone.
    #[test]
    fn a_different_key_stamp_is_keys_for_that_bot_only() {
        let root = tempfile::tempdir().expect("tempdir");
        let text = shared_with(&[
            ("sales", "llm.api_key_env = \"NS_K\""),
            ("returns", "llm.api_key_env = \"NS_R\""),
        ]);
        let names = |id: &str| vec![format!("NS_{id}")];
        let stamp = |names: &[String], value: &str| {
            let value = value.to_string();
            KeyStamp::of(names, &move |_| Some(value.clone()))
        };
        let mut running = load(root.path(), &text);
        let mut wanted = load(root.path(), &text);
        running[0].own_keys = stamp(&names("K"), "old");
        wanted[0].own_keys = stamp(&names("K"), "new");
        running[1].own_keys = stamp(&names("R"), "same");
        wanted[1].own_keys = stamp(&names("R"), "same");
        assert_eq!(
            changed(&bot_diff(&running, &wanted)),
            only("sales", ChangedPart::Keys)
        );
    }

    /// O2: `key_names` puts a bot's `provider:` model key in that bot's own and Shared's key in
    /// the shared ones, beside the serve token.
    #[test]
    fn key_names_puts_a_prefix_model_key_in_the_bot_s_own_and_shared_s_key_in_shared() {
        let root = tempfile::tempdir().expect("tempdir");
        let text = shared_with(&[
            ("sales", "model = \"mistral:mistral-small-latest\""),
            ("plain", ""),
        ]);
        let (shared, own) = key_names(&load(root.path(), &text));
        assert_eq!(
            shared,
            [
                (SharedPart::Llm, "SHOP_KEY".to_string()),
                // Shared's summarizer: the emitter's own key is not inherited.
                (SharedPart::Llm, "OPENROUTER_API_KEY".to_string()),
                (SharedPart::Serve, "NS_SERVE_TOKEN".to_string()),
            ]
        );
        assert_eq!(
            own,
            [
                (BotId::new("sales"), vec!["MISTRAL_API_KEY".to_string()]),
                (BotId::new("plain"), Vec::new()),
            ]
        );
    }

    /// A persona edit is a bot's change, and a `[whatsapp]` key is applied live: neither takes a
    /// restart.
    #[test]
    fn a_persona_or_whatsapp_key_change_needs_no_restart() {
        let root = folder();
        let base = format!(
            "{TWO_BOTS}[whatsapp]\naccess_token_env = \"WA_TOKEN\"\napp_secret_env = \"WA_SECRET\"\n"
        )
        .replace(
            "modules = [\"shop\"]\n",
            "modules = [\"shop\"]\nwhatsapp_numbers = [\"111\"]\n",
        );
        let running = load(root.path(), &base);
        write(root.path(), "personas/sales.md", "Sell briskly.\n");
        let wanted = load(root.path(), &base.replace("WA_TOKEN", "WA_TOKEN_2"));
        assert!(needs_restart(&running[0].app, &wanted[0].app).is_empty());
        assert!(needs_restart(&running[1].app, &wanted[1].app).is_empty());
    }
}
