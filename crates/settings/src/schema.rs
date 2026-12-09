//! What the page may change, and what each field means.
//!
//! A curated list rather than "edit any key you like". Three reasons, and
//! the third is the one that matters: a named list can be rendered as a form
//! with the right control and the right help text; it can be validated per
//! field instead of per file; and it cannot be used to write a key the
//! config does not read, which is how a settings page ends up with settings
//! that quietly do nothing.
//!
//! A field is a dotted path into the document ([`crate::document`]), so
//! adding one is a line here and nothing else.

use crate::config::AppConfig;
use crate::secrets::Reference;

/// Which control the page draws, and what the value must parse as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Text,
    /// A longer text: the persona is paragraphs, not a line.
    Paragraph,
    Number,
    Flag,
    /// One of a fixed set.
    Choice,
    /// A list of strings, one per line in the page.
    List,
    /// Text, and the *name of a variable* rather than a value. Rendered
    /// beside whether that variable is set, because naming a variable
    /// nobody exported is the likeliest mistake on this page.
    EnvName,
    /// The name of one persona in the shared library. A choice, but over a
    /// set that is on disk rather than in this file, so it cannot be a
    /// [`Kind::Choice`] with its fixed list.
    PersonaRef,
    /// Names of modules in the shared library. Several, and they add to
    /// whatever the bot defines inline rather than replacing it.
    ModuleRefs,
}

/// Where a field is written (S5k). Everything is in `config.toml`: its own
/// tables, or one `[[bots]]` entry. The allowlist is keyed by (owner, path).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Owner {
    /// config.toml's own tables; the path is dotted from the top (`llm.provider`).
    Config,
    /// One `[[bots]]` entry; the path is a key of that entry (`model`).
    Bot,
}

/// Whether a bot may set a field for itself over Shared's value (page plan 3f).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PerBot {
    /// One value for every bot: a field of the process's own, or a field that is a `[[bots]]`
    /// entry's own key already ([`Owner::Bot`]; its [`Field::shared`] says what it stands in for).
    Shared,
    /// A field of config.toml's own tables that a bot may also write in its entry, as a dotted
    /// key at the same path (`memory.window_turns = 10`); its path is in
    /// [`crate::bots::BOT_OVERRIDES`].
    Override,
}

/// The shell's tab a section is drawn on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Tab {
    Flows,
    Bot,
    Connectors,
    Advanced,
}

/// When a section is drawn at all (S5k): some values only matter while config.toml lists bots
/// (each bot's own, and what a bot takes when it leaves a field out), some only while it lists
/// none (the one bot's persona, modules and flow, written straight into config.toml).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Shown {
    Always,
    /// Only while config.toml lists `[[bots]]`.
    Bots,
    /// Only while it lists none.
    NoBots,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct Field {
    /// Which file this writes; with `path`, the allowlist's key.
    pub owner: Owner,
    /// The dotted path this writes, e.g. `llm.emitter.model`.
    pub path: &'static str,
    pub label: &'static str,
    pub kind: Kind,
    /// Shown under the control. Says what the setting *does*, not what it
    /// is called.
    pub help: &'static str,
    /// For [`Kind::Choice`].
    pub choices: &'static [&'static str],
    /// What the config does when this is left empty.
    pub default: &'static str,
    /// Whether a bot may set this field for itself (page plan 3f).
    pub per_bot: PerBot,
    /// On a bot field that stands in for a Shared one, that field's path: `model` for
    /// `llm.emitter.model`, `persona` for `library.persona`. `None` on every other field.
    pub shared: Option<&'static str>,
}

/// One block of a tab. A field's tab is its section's; every field of a
/// section has one owner, so one Save writes one file.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Section {
    pub tab: Tab,
    pub shown: Shown,
    pub title: &'static str,
    pub note: &'static str,
    pub fields: &'static [Field],
}

/// A field of config.toml's own tables.
const fn field(
    path: &'static str,
    label: &'static str,
    kind: Kind,
    help: &'static str,
    default: &'static str,
) -> Field {
    Field {
        owner: Owner::Config,
        path,
        label,
        kind,
        help,
        choices: &[],
        default,
        per_bot: PerBot::Shared,
        shared: None,
    }
}

/// A field of config.toml's own tables that a bot may also set for itself (page plan 3f).
const fn overridable(
    path: &'static str,
    label: &'static str,
    kind: Kind,
    help: &'static str,
    default: &'static str,
) -> Field {
    let mut f = field(path, label, kind, help, default);
    f.per_bot = PerBot::Override;
    f
}

/// A bot field that stands in for the Shared field at `shared` (page plan 3f).
const fn instead_of(mut f: Field, shared: &'static str) -> Field {
    f.shared = Some(shared);
    f
}

/// A key of one `[[bots]]` entry (S5k).
const fn bot_field(
    path: &'static str,
    label: &'static str,
    kind: Kind,
    help: &'static str,
    default: &'static str,
) -> Field {
    Field {
        owner: Owner::Bot,
        path,
        label,
        kind,
        help,
        choices: &[],
        default,
        per_bot: PerBot::Shared,
        shared: None,
    }
}

const fn choice(
    path: &'static str,
    label: &'static str,
    choices: &'static [&'static str],
    help: &'static str,
    default: &'static str,
) -> Field {
    Field {
        owner: Owner::Config,
        path,
        label,
        kind: Kind::Choice,
        help,
        choices,
        default,
        per_bot: PerBot::Shared,
        shared: None,
    }
}

const MODEL_HELP: &str = "The model that chooses the actions and writes the reply, so the choice \
     that decides how good the agent is. A turn that acts and then answers costs two calls to it \
     unless `llm.act_and_answer` is on, which it is not by default.";

/// The model as `config.toml` holds it: every bot's, unless a bot names its own (S5b).
const PROCESS_MODEL: &[Field] = &[
    overridable(
        "llm.provider",
        "Provider",
        Kind::Text,
        "A preset name: openrouter, ollama, lmstudio, groq, openai, mistral, \
         llamacpp. It supplies the endpoint, the key's variable name, a default \
         model and the provider's rate limit.",
        "openrouter",
    ),
    overridable(
        "llm.base_url",
        "Endpoint",
        Kind::Text,
        "Spelled out, when the provider is not one of the presets. Anything \
         speaking OpenAI-style /v1/chat/completions with function tools works.",
        "the preset's",
    ),
    overridable(
        "llm.api_key_env",
        "API key variable",
        Kind::EnvName,
        "The name of the variable holding the provider key, not the key.",
        "the preset's",
    ),
    field(
        "llm.emitter.model",
        "Model",
        Kind::Text,
        MODEL_HELP,
        "the provider's default",
    ),
];

const ENV_OVERRIDE: &str =
    "config.toml's model and provider account; a bot may set its own. The key itself is never \
     here: a field names a variable and the Keys tab gives it its value. NS_PROVIDER and NS_MODEL, \
     when set in the environment ns-app starts with, override the provider and the model for \
     every bot.";

/// Every field the page may write, by tab. The order is the order drawn.
pub const SECTIONS: &[Section] = &[
    // ---- Bot ----
    Section {
        tab: Tab::Bot,
        shown: Shown::Always,
        title: "Model",
        note: ENV_OVERRIDE,
        fields: PROCESS_MODEL,
    },
    // S5k: each bot's own keys, saved into its `[[bots]]` entry.
    Section {
        tab: Tab::Bot,
        shown: Shown::Bots,
        title: "This bot's name",
        note: "A label for this page; customers never see it. The id beside it names the bot's \
               files, conversations and tokens, so it never changes.",
        fields: &[bot_field(
            "name",
            "Name",
            Kind::Text,
            "At most 64 characters. Empty: the page shows the id.",
            "the id",
        )],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Bots,
        title: "This bot's model",
        note: "Left empty, the bot runs on the model above. \"model-id\" changes only the model; \
               \"provider:model-id\" also takes that provider's endpoint and key variable.",
        fields: &[instead_of(
            bot_field("model", "Model", Kind::Text, MODEL_HELP, "config.toml's"),
            "llm.emitter.model",
        )],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Bots,
        title: "This bot's persona",
        note: "What this bot is, in its own words. Left out, it takes the persona under \
               Advanced. Its own text beats a shared persona.",
        fields: &[
            instead_of(
                bot_field(
                    "persona",
                    "Shared persona",
                    Kind::PersonaRef,
                    "One of personas/.",
                    "config.toml's",
                ),
                "library.persona",
            ),
            instead_of(
                bot_field(
                    "persona_text",
                    "Its own persona",
                    Kind::Paragraph,
                    "This bot, in its own words.",
                    "config.toml's",
                ),
                "persona.text",
            ),
        ],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Bots,
        title: "This bot's modules",
        note: "Shared files of tools in modules/. A list of its own replaces the one under \
               Advanced; an empty list is none.",
        fields: &[instead_of(
            bot_field(
                "modules",
                "Shared modules",
                Kind::ModuleRefs,
                "Editing one below changes it for every bot that names it, and says which.",
                "config.toml's",
            ),
            "library.modules",
        )],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Bots,
        title: "This bot's flows",
        note: "The flow this bot runs on every turn, looked for in its own folder \
               (bots/<id>/flows/) first, then the shared flows/.",
        fields: &[
            instead_of(
                bot_field(
                    "flow",
                    "Default flow",
                    Kind::Text,
                    "The flow it runs. Empty: config.toml's, else none.",
                    "config.toml's",
                ),
                "library.flow",
            ),
            instead_of(
                bot_field(
                    "rest_flow",
                    "Rest flow",
                    Kind::Text,
                    "Test chat only: where the conversation sits when no other flow is on.",
                    "config.toml's",
                ),
                "library.rest_flow",
            ),
        ],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Bots,
        title: "How this bot is reached",
        note: "Its WhatsApp numbers, with config.toml's one WhatsApp account, its Telegram bot, \
               and whether a web or socket token may name it.",
        fields: &[
            bot_field(
                "whatsapp_numbers",
                "WhatsApp numbers",
                Kind::List,
                "Meta phone_number_ids, one per line. A number belongs to one bot.",
                "none",
            ),
            bot_field(
                "telegram_token_env",
                "Telegram token variable",
                Kind::EnvName,
                "The variable holding the token BotFather gave this bot's Telegram bot. One \
                 Telegram bot per bot, and a variable named by one bot only.",
                "not on Telegram",
            ),
            bot_field(
                "web",
                "Reached by web and socket tokens",
                Kind::Flag,
                "Off for a bot reached only by WhatsApp.",
                "on",
            ),
        ],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::NoBots,
        title: "Persona",
        note: "What the agent is, in its own words; every turn carries it. Either a shared \
               persona from the library, named rather than copied so a correction reaches \
               every bot using it, or text of its own.",
        fields: &[
            field(
                "library.persona",
                "Shared persona",
                Kind::PersonaRef,
                "One of personas/. If the same file also writes its own text, the own text \
                 wins and the shared one sits unused.",
                "none",
            ),
            field(
                "persona.text",
                "Its own persona",
                Kind::Paragraph,
                "This agent, in its own words.",
                "the process persona",
            ),
        ],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::NoBots,
        title: "Modules",
        note: "Shared files of tools in modules/. They add to whatever the bot defines \
               for itself: this bot also has X, rather than only X.",
        fields: &[field(
            "library.modules",
            "Shared modules",
            Kind::ModuleRefs,
            "Editing one below changes it for every bot that names it, and says which.",
            "none",
        )],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Always,
        title: "Buttons and forms",
        note: "Replies may carry buttons, choice lists and forms the engine decides: Confirm and                Cancel before an action that cannot be undone, Continue and Not now for a paused                flow, and a form for a flow's details that have an input type. The web chat draws                them; WhatsApp gets text for now. The test chat always shows them.",
        fields: &[
            overridable(
                "chat.elements",
                "Show buttons and forms",
                Kind::Flag,
                "Off: every reply is text and every answer is read as text. Once on, a                  conversation that has shown a button cannot be opened by a build from before                  the buttons existed, so going back to one means keeping those conversations                  closed.",
                "off",
            ),
            overridable(
                "chat.labels.confirm",
                "Confirm",
                Kind::Text,
                "The button that does an action that cannot be undone. At most 20 characters.",
                "Confirm",
            ),
            overridable(
                "chat.labels.cancel",
                "Cancel",
                Kind::Text,
                "The button that leaves it undone. At most 20 characters.",
                "Cancel",
            ),
            overridable(
                "chat.labels.continue",
                "Continue",
                Kind::Text,
                "The button that goes back to a paused flow. At most 20 characters.",
                "Continue",
            ),
            overridable(
                "chat.labels.not_now",
                "Not now",
                Kind::Text,
                "The button that leaves the paused flow paused. At most 20 characters.",
                "Not now",
            ),
            overridable(
                "chat.labels.choose",
                "Choose",
                Kind::Text,
                "The button that opens a choice list on WhatsApp. At most 20 characters.",
                "Choose",
            ),
            overridable(
                "chat.labels.please_send",
                "Please send",
                Kind::Text,
                "Starts the line naming a form's details where the form cannot be drawn:                  \"Please send: Order number, Email\". At most 20 characters.",
                "Please send",
            ),
        ],
    },
    // ---- Connectors ----
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "The socket",
        note: "One JSON object per line: what a desktop app or a script connects to. The \
               process's, shared by every bot: there is one socket.",
        fields: &[
            field(
                "serve.listen",
                "Listen on",
                Kind::Text,
                "host:port. Loopback unless you also allow remote.",
                "127.0.0.1:7375",
            ),
            field(
                "serve.token_env",
                "Shared token variable",
                Kind::EnvName,
                "The variable holding the one token every client presents. Read only \
                 under `shared` (Advanced).",
                "NS_SERVE_TOKEN",
            ),
            field(
                "serve.max_connections",
                "Connections at once",
                Kind::Number,
                "Machine-wide. The next one is closed as it is accepted.",
                "8",
            ),
            field(
                "serve.allow_remote",
                "Allow a non-loopback address",
                Kind::Flag,
                "Off, a bind to anything but loopback is refused at startup. There is no \
                 TLS here: terminate it in front.",
                "off",
            ),
        ],
    },
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "Web chat",
        note: "The HTTP endpoint: web chat windows, one-shot requests, and every platform \
               webhook. The process's, shared by every bot. Leave the address empty and \
               it is never opened.",
        fields: &[
            field(
                "http.listen",
                "Listen on",
                Kind::Text,
                "host:port, or empty for not at all.",
                "not opened",
            ),
            field(
                "http.origins",
                "Browser origins allowed",
                Kind::List,
                "One per line. `*` for a widget embedded on customer sites whose domains \
                 you do not know. Empty means no cross-origin page may open a window.",
                "none",
            ),
            field(
                "http.reply_timeout_ms",
                "Wait for a reply (ms)",
                Kind::Number,
                "How long POST /v1/messages holds a request open before it answers 504. \
                 The turn keeps running either way.",
                "120000",
            ),
            field(
                "http.max_connections",
                "Connections at once",
                Kind::Number,
                "",
                "256",
            ),
            field(
                "http.allow_remote",
                "Allow a non-loopback address",
                Kind::Flag,
                "Same rule as the socket, for the same reason.",
                "off",
            ),
        ],
    },
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "WhatsApp: the account",
        note: "Fill this in only when a bot is reachable on WhatsApp. The one account every \
               bot's numbers use; the endpoint deliveries arrive on is below. A running serve \
               picks up a change here, and to the keys, at once.",
        fields: &[
            field(
                "whatsapp.phone_number_id",
                "Business phone number id",
                Kind::Text,
                "Meta's id for the business number. The only thing in a delivery that \
                 says which bot it is for, and it is inside the signed payload.",
                "unset",
            ),
            field(
                "whatsapp.access_token_env",
                "Access token variable",
                Kind::EnvName,
                "The variable holding the token replies are sent with.",
                "unset",
            ),
            field(
                "whatsapp.app_secret_env",
                "App secret variable",
                Kind::EnvName,
                "The variable holding the secret Meta signs deliveries with.",
                "unset",
            ),
        ],
    },
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "WhatsApp: the endpoint",
        note: "The process's, shared by every bot: deliveries for all of them arrive on \
               the one HTTP endpoint.",
        fields: &[
            field(
                "http.seen_path",
                "Answered-messages file",
                Kind::Text,
                "The file of answered message ids kept before the inbox in the store took \
                 over. serve reads it once, at start, into an empty inbox, so a redelivery of \
                 an old message is not answered twice; after that it can be deleted.",
                "ns-webhooks-seen.tsv",
            ),
            field(
                "http.whatsapp_verify_token_env",
                "Verify token variable",
                Kind::EnvName,
                "The variable holding the token Meta echoes during its one-off \
                 verification. One per process, because the endpoint is.",
                "unset",
            ),
        ],
    },
    // Telegram plan T5: the address both platforms reach this process at, and the Bot API.
    // Each listed bot names its own token under the bot; `token_env` is `local`'s.
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "Telegram",
        note: "Fill this in only when a bot is reachable on Telegram. Each bot's token is \
               named under the bot; serve tells Telegram to deliver to the public address \
               below, and to stop when a token is removed. A running serve picks up a change \
               here, and to the tokens, at once.",
        fields: &[
            field(
                "http.public_url",
                "Public address",
                Kind::Text,
                "Where Telegram reaches this process, behind whatever terminates TLS in front \
                 of it: https:// and port 443, 80, 88 or 8443 (https://bot.example.com). \
                 Telegram delivers to <address>/hooks/telegram.",
                "unset: Telegram stays closed",
            ),
            field(
                "telegram.token_env",
                "Token variable (one bot)",
                Kind::EnvName,
                "With no bots listed: the variable holding the bot local's token. With bots \
                 listed, leave it empty and name each bot's token under the bot.",
                "unset",
            ),
            field(
                "telegram.api_base",
                "Bot API address",
                Kind::Text,
                "Telegram's own unless a local Bot API server is run.",
                "https://api.telegram.org",
            ),
        ],
    },
    // `[datastore]` and `[router]` are config.toml's: every bot reads its one `[datastore]` (S3,
    // `bots::datastore_of`).
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "Product data",
        note: "The searchable catalogue: an index service, filled from the shop by the importer. \
               Saved as one section and checked the way startup checks it, so a half-filled \
               one is refused with startup's own message. Grades under \
               [datastore.source.conditions] are edited in the file.",
        fields: &[
            field(
                "datastore.url",
                "Index service address",
                Kind::Text,
                "http(s)://host:port. Empty: no catalogue, and the whole section is removed.",
                "unset",
            ),
            field(
                "datastore.key_env",
                "Search key variable",
                Kind::EnvName,
                "The key the chatbot searches with.",
                "NS_DATASTORE_KEY",
            ),
            field(
                "datastore.import_key_env",
                "Import key variable",
                Kind::EnvName,
                "The key the importer writes with; read by the importer only. Not the search key.",
                "NS_DATASTORE_IMPORT_KEY",
            ),
            field(
                "datastore.index_prefix",
                "Index prefix",
                Kind::Text,
                "What every index name starts with.",
                "local",
            ),
            field(
                "datastore.info",
                "Information index",
                Kind::Flag,
                "Also search the shop's information pages (search_info).",
                "on",
            ),
            field(
                "datastore.keep_sold_days",
                "Keep sold items (days)",
                Kind::Number,
                "How long a sold piece stays findable as sold.",
                "7",
            ),
            field(
                "datastore.quick_every",
                "Quick sync every",
                Kind::Text,
                "A duration such as 90s, 5m or 2h.",
                "1m",
            ),
            field(
                "datastore.compare_every",
                "Compare with the shop every",
                Kind::Text,
                "A duration such as 90s, 5m or 2h.",
                "30m",
            ),
            field(
                "datastore.full_sync_at",
                "Full sync at",
                Kind::Text,
                "A time of day, HH:MM.",
                "01:00",
            ),
            choice(
                "datastore.source.kind",
                "Shop",
                &["prestashop"],
                "The shop the importer reads.",
                "required",
            ),
            field(
                "datastore.source.url",
                "Shop address",
                Kind::Text,
                "The shop's web service address.",
                "required",
            ),
            field(
                "datastore.source.key_env",
                "Shop key variable",
                Kind::EnvName,
                "The shop's web service key.",
                "required",
            ),
            field(
                "datastore.source.currency",
                "Currency",
                Kind::Text,
                "Three letters, e.g. CZK.",
                "required",
            ),
            field(
                "datastore.source.page_url",
                "Product page address",
                Kind::Text,
                "How a product's page address is built from the shop's.",
                "required",
            ),
            field(
                "datastore.source.order_lines",
                "Read order lines",
                Kind::Flag,
                "Also read sold quantities from the shop's orders.",
                "off",
            ),
            field(
                "datastore.source.stock_list_every",
                "Stock list every",
                Kind::Text,
                "A duration such as 90s, 5m or 2h.",
                "the importer's",
            ),
            choice(
                "datastore.live_stock.kind",
                "Live stock check: shop",
                &["prestashop"],
                "Where stock is checked at answer time. Empty: the shop above, with its key.",
                "the shop above",
            ),
            field(
                "datastore.live_stock.url",
                "Live stock check: address",
                Kind::Text,
                "Needed when a live stock shop is chosen.",
                "the shop above",
            ),
            field(
                "datastore.live_stock.key_env",
                "Live stock check: key variable",
                Kind::EnvName,
                "Needed when a live stock shop is chosen.",
                "the shop above",
            ),
            overridable(
                "router.enabled",
                "Route turns by tier",
                Kind::Flag,
                "On: a turn read as chat is not offered search_products, get_product and \
                 search_info. Off: the catalogue tools are offered on every turn.",
                "on",
            ),
        ],
    },
    // `[pointer]` is config.toml's: every bot's tools are built from it.
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "Pointer",
        note: "The pointer agent on another machine, offered as tools. NS_POINTER_ADDR, when \
               set in the environment ns-app starts with, wins over the address here.",
        fields: &[
            field(
                "pointer.addr",
                "Agent address",
                Kind::Text,
                "host:port of the agent. Empty: no pointer, and the whole section is removed.",
                "unset",
            ),
            field(
                "pointer.token_env",
                "Token variable",
                Kind::EnvName,
                "The variable holding the agent's token. Startup refuses an address with no token.",
                "NS_POINTER_TOKEN",
            ),
            field(
                "pointer.messages",
                "Read the agent's compose box",
                Kind::Flag,
                "So the person at that machine can talk back mid-task.",
                "on",
            ),
        ],
    },
    // ---- Advanced ----
    Section {
        tab: Tab::Advanced,
        shown: Shown::Bots,
        title: "What a bot takes when it leaves a field out",
        note: "config.toml's library, persona and flows. A bot whose entry leaves one of these \
               out runs on this.",
        fields: &[
            field(
                "library.persona",
                "Shared persona",
                Kind::PersonaRef,
                "One of personas/. If config.toml also writes its own text, the own text wins.",
                "none",
            ),
            field(
                "persona.text",
                "Persona",
                Kind::Paragraph,
                "What the agent is, in its own words.",
                "empty",
            ),
            field(
                "library.modules",
                "Shared modules",
                Kind::ModuleRefs,
                "Editing one below changes it for every bot that names it, and says which.",
                "none",
            ),
            field(
                "library.flow",
                "Flow",
                Kind::Text,
                "One of flows/: what a bot that names no flow runs.",
                "none",
            ),
            field(
                "library.rest_flow",
                "Rest flow",
                Kind::Text,
                "Test chat only: a bot's rest flow when it names none.",
                "the general bot",
            ),
        ],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Serving",
        note: "config.toml's, for every bot: how callers prove who they are, how many \
               turns run at once, and how much of a conversation rides verbatim.",
        fields: &[
            choice(
                "serve.auth",
                "How a client proves who it is",
                &["shared", "jwt"],
                "`shared` is one token for everyone and proves nothing, so it is refused \
                 off loopback and `ns-app serve` refuses more than one bot under it. \
                 `jwt` is a signed token per person, verified against each bot's own \
                 signing keys.",
                "shared",
            ),
            overridable(
                "engine.serve_worker_slots",
                "Turns at once, per bot",
                Kind::Number,
                "Under `ns-app serve`, how many of one bot's conversations may be \
                 mid-turn together. What a slot overlaps is waiting, so more of them is \
                 close to free.",
                "4",
            ),
            overridable(
                "memory.window_turns",
                "Turns kept verbatim",
                Kind::Number,
                "How many recent turns ride on every call word for word. Older ones are \
                 folded into a rolling summary.",
                "6",
            ),
        ],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Database",
        note: "config.toml. Every bot shares the one database.",
        fields: &[field(
            "store.path",
            "Database",
            Kind::Text,
            "The event log, which is the only history the engine has.",
            "ns.sqlite",
        )],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Credentials",
        note: "Read only under `jwt`. Every bot's tokens are signed with these; a token's bot \
               claim names the bot. Two variables mean a \
               rotation is in progress: the first is what tokens are signed with now, the \
               second the key it replaced, still accepted until everything minted under it \
               expires.",
        fields: &[
            field(
                "auth.signing_key_envs",
                "Signing key variables",
                Kind::List,
                "One per line, current first.",
                "none",
            ),
            field(
                "auth.iat_floor",
                "Refuse tokens issued before (unix seconds)",
                Kind::Number,
                "The way to revoke everything minted up to a breach, without \
                 a revocation list. 0 means no floor.",
                "0",
            ),
        ],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::NoBots,
        title: "Shared flow",
        note: "The flow config.toml runs, from the shared flows/: with no [[bots]] listed, the \
               one bot's flow.",
        fields: &[field(
            "library.flow",
            "Flow",
            Kind::Text,
            "One of flows/. Its newest version runs; the agent is offered only the tools \
             the flow names. Empty: no flow.",
            "none",
        )],
    },
    // `[recall]` is read by each engine (`factory.rs`, the engine's `recall_hybrid`); `[models]` is the
    // one local model service this machine runs.
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Recall",
        note: "How the bot finds what was said before. The hybrid path is read only on Task \
               and Deep turns.",
        fields: &[
            field(
                "recall.hybrid",
                "Hybrid recall",
                Kind::Flag,
                "Embeddings and a reranker beside the word search. Inert without an encoder: \
                 the local model service (below) or the provider.",
                "off",
            ),
            choice(
                "recall.encoder",
                "Encoder",
                &["local", "remote"],
                "local: the model service on this machine. remote: the [llm] provider, which \
                 then receives every stored fact, message and reply to embed.",
                "local",
            ),
            field(
                "recall.embed_model",
                "Embedding model",
                Kind::Text,
                "Recorded beside every stored vector; changing it invalidates the index.",
                "bge-m3",
            ),
            field(
                "recall.rerank_model",
                "Rerank model",
                Kind::Text,
                "The provider's reranker id. Required with the remote encoder.",
                "unset",
            ),
            field(
                "recall.coarse_k",
                "Candidates per arm",
                Kind::Number,
                "Before rank fusion. More is not better here: measured, past ten it misses more.",
                "10",
            ),
            field(
                "recall.rerank_budget_ms",
                "Time budget (ms)",
                Kind::Number,
                "After this the hybrid path gives up and the word search's list is used.",
                "800",
            ),
        ],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Local model service",
        note: "config.toml's: the one model service this machine runs, for every bot.",
        fields: &[
            field(
                "models.enabled",
                "Use the local model service",
                Kind::Flag,
                "The scorer and the local encoder. Off: neither is built.",
                "off",
            ),
            field(
                "models.base_url",
                "Address",
                Kind::Text,
                "Where it listens.",
                "http://127.0.0.1:7374",
            ),
            field(
                "models.timeout_ms",
                "Timeout (ms)",
                Kind::Number,
                "Per call.",
                "2000",
            ),
        ],
    },
    // ---- Flows ----
    Section {
        tab: Tab::Flows,
        shown: Shown::NoBots,
        title: "Rest flow",
        note: "Test chat only: ns-app runs one flow, so it has nothing to rest between yet.",
        fields: &[field(
            "library.rest_flow",
            "Rest flow",
            Kind::Text,
            "One of this bot's own flows: where the conversation sits when no other \
             flow is on, and where a flow's edge to \"rest\" leads. Empty: the general bot.",
            "the general bot",
        )],
    },
];

/// The field this owner may write at this path, or nothing: the server's
/// allowlist as well as its lookup. A path no section drew a control for is
/// a caller writing keys of its own choosing, and is refused.
pub fn field_of(owner: Owner, path: &str) -> Option<&'static Field> {
    SECTIONS
        .iter()
        .flat_map(|s| s.fields.iter())
        .find(|f| f.owner == owner && f.path == path)
}

/// Every field, in drawing order.
pub fn fields() -> impl Iterator<Item = &'static Field> {
    SECTIONS.iter().flat_map(|s| s.fields.iter())
}

/// Every variable config.toml names, with what it is for and the path naming it (S5j): its own
/// sections, and each bot's own provider key: one its roles resolve to, as
/// [`crate::bots::bot_app`] builds the bot from `base_text`, that is none of Shared's (page plan
/// 3b). A bot's own `llm.api_key_env` is named at `bots.<id>.llm.api_key_env`, a key its
/// `provider:` model prefix brings at `bots.<id>.model`.
///
/// `base` is `base_text` as startup parses it (its datastore resolved by the caller). Built by
/// reading the config rather than by listing the environment: a page that showed every variable
/// on the machine would be a way to learn what else is running on it.
pub fn variables_named(base: &AppConfig, base_text: &str) -> Vec<Reference> {
    let mut named: Vec<Reference> = Vec::new();
    let mut note = |name: Option<&str>, what: &str, path: &str| {
        if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
            named.push(Reference {
                name: name.to_string(),
                used_for: what.to_string(),
                path: path.to_string(),
            });
        }
    };

    // The provider key, per role, as each role actually resolves — a role
    // pointed at another provider has another key, and the page should say
    // so rather than showing the one from `[llm]`.
    match base.llm.roles() {
        Ok(targets) => {
            for target in targets {
                if !target.local {
                    note(
                        Some(&target.api_key_env),
                        &format!("the {}'s provider key", target.role.as_str()),
                        key_path(&base.llm, target.role),
                    );
                }
            }
        }
        // A config too broken to resolve roles still names a key.
        Err(_) => note(
            base.llm.api_key_env.as_deref(),
            "the provider key",
            "llm.api_key_env",
        ),
    }
    // S5j, page plan 3b: a bot whose own `model` or `llm` keys move it to another key reaches for
    // that key; one that stays on Shared's uses Shared's, listed above.
    for (name, what, path) in bots_own_keys(base, base_text) {
        note(Some(&name), &what, &path);
    }
    if base.serve.auth == crate::config::AuthMode::Shared {
        note(
            Some(&base.serve.token_env),
            "the shared socket token",
            "serve.token_env",
        );
    }
    // S5j: the keys tokens are signed with. `ns-app serve` reads them under jwt
    // (`factory::signing_keys`); listed either way, so a switch to jwt finds them.
    for (index, env) in base.auth.signing_key_envs.iter().enumerate() {
        let which = if index == 0 { "current" } else { "previous" };
        note(
            Some(env),
            &format!("the {which} signing key"),
            "auth.signing_key_envs",
        );
    }
    note(
        Some(&base.http.whatsapp_verify_token_env),
        "the WhatsApp verification token",
        "http.whatsapp_verify_token_env",
    );
    if let Some(whatsapp) = &base.whatsapp {
        for (name, what, path) in [
            (
                &whatsapp.access_token_env,
                "the WhatsApp access token",
                "whatsapp.access_token_env",
            ),
            (
                &whatsapp.app_secret_env,
                "the WhatsApp app secret",
                "whatsapp.app_secret_env",
            ),
        ] {
            note(Some(name), what, path);
        }
    }
    // Telegram plan T5: the bot local's token, and each listed bot's.
    if let Some(telegram) = &base.telegram {
        note(
            Some(&telegram.token_env),
            "the Telegram bot token",
            "telegram.token_env",
        );
    }
    for bot in &base.bots {
        note(
            bot.telegram_token_env.as_deref(),
            &format!("{}'s Telegram bot token", bot.id),
            &format!("bots.{}.telegram_token_env", bot.id),
        );
    }
    if let Some(pointer) = &base.pointer {
        note(
            Some(&pointer.token_env),
            "the pointer agent's token",
            "pointer.token_env",
        );
    }
    // Resolved by the caller the way the runtime resolves it (`AppConfig.datastore` is not read by
    // serde).
    if let Some(datastore) = &base.datastore {
        for (name, what, path) in datastore_keys(datastore) {
            note(Some(&name), what, path);
        }
    }
    named
}

/// Each listed bot's own provider keys, as (name, what it is for, path naming it): the keys its
/// roles resolve to through [`crate::bots::bot_app`] that none of Shared's roles resolve to.
///
/// A bot that does not build (the page shows its refusal on its row) still names the key
/// variables its entry writes, so no variable a bot names is missing from the list.
fn bots_own_keys(base: &AppConfig, base_text: &str) -> Vec<(String, String, String)> {
    let shared: Vec<String> = base
        .llm
        .roles()
        .map(|targets| {
            targets
                .into_iter()
                .filter(|t| !t.local)
                .map(|t| t.api_key_env)
                .collect()
        })
        .unwrap_or_default();
    let table = toml::from_str::<toml::Table>(base_text).ok();
    let mut keys: Vec<(String, String, String)> = Vec::new();
    for bot in &base.bots {
        // Per bot, each name once: an emitter and a summarizer on one key are one row.
        let mut own: Vec<(String, String, String)> = Vec::new();
        let mut push = |name: &str, what: String, path: String| {
            let name = name.trim();
            if !name.is_empty()
                && !shared.iter().any(|s| s == name)
                && !own.iter().any(|(n, _, _)| n == name)
            {
                own.push((name.to_string(), what, path));
            }
        };
        let built = table
            .as_ref()
            .and_then(|t| crate::bots::bot_app(t, bot).ok());
        match built {
            Some(app) => {
                for target in app.llm.roles().unwrap_or_default() {
                    if target.local {
                        continue;
                    }
                    let what = match target.role {
                        crate::config::Role::Emitter => format!("{}'s provider key", bot.id),
                        role => format!("{}'s {} provider key", bot.id, role.as_str()),
                    };
                    let path = match key_path(&app.llm, target.role) {
                        // The bot's `model` is its emitter's model.
                        "llm.emitter.model" => format!("bots.{}.model", bot.id),
                        other => format!("bots.{}.{other}", bot.id),
                    };
                    push(&target.api_key_env, what, path);
                }
            }
            None => {
                for path in [
                    "api_key_env",
                    "emitter.api_key_env",
                    "summarizer.api_key_env",
                ] {
                    let written = bot
                        .llm
                        .as_ref()
                        .and_then(|llm| crate::bots::at_path(llm, path))
                        .and_then(toml::Value::as_str);
                    if let Some(name) = written {
                        push(
                            name,
                            format!("{}'s provider key", bot.id),
                            format!("bots.{}.llm.{path}", bot.id),
                        );
                    }
                }
            }
        }
        keys.extend(own);
    }
    keys
}

/// The key variables a resolved `[datastore]` reads, with what each is for and the path naming it.
/// The shop's key is named by its source; a live stock check with its own shop names its own.
fn datastore_keys(
    datastore: &nsdatastore::DatastoreConfig,
) -> Vec<(String, &'static str, &'static str)> {
    let mut keys = vec![
        (
            datastore.key_env.as_str().to_string(),
            "product search key",
            "datastore.key_env",
        ),
        (
            datastore.import_key_env.as_str().to_string(),
            "product import key (the importer's)",
            "datastore.import_key_env",
        ),
    ];
    if let Ok(shop) = datastore.source.key_env() {
        keys.push((
            shop.as_str().to_string(),
            "shop key",
            "datastore.source.key_env",
        ));
    }
    if let Some(live) = &datastore.live_stock {
        keys.push((
            live.key_env.as_str().to_string(),
            "live stock check key",
            "datastore.live_stock.key_env",
        ));
    }
    keys
}

/// The variable the test chat's classifier key is read from; the Keys tab lists it (U-D4).
// shortcut: the key variable is fixed to OPENROUTER_API_KEY, not configurable; make it a setting when
// a bot needs Jev on another key.
pub const JEV_KEY_ENV: &str = "OPENROUTER_API_KEY";

/// The variables the admin's own test chat reads, which no config names: the Keys tab lists them
/// anyway, so the one key the test chat needs is not a name to know by heart (U-D4).
///
/// Kept out of [`variables_named`], which is what the config names: a config on a local provider
/// names no key, and that stays true.
pub fn test_chat_variables() -> Vec<Reference> {
    vec![Reference {
        name: JEV_KEY_ENV.to_string(),
        used_for: "test chat classifier (Jev)".to_string(),
        path: crate::secrets::TEST_CHAT_PATH.to_string(),
    }]
}

fn has_prefix(model: &Option<String>) -> bool {
    model
        .as_deref()
        .is_some_and(|spec| nsllm::provider::split_model(spec).0.is_some())
}

/// The control that decided the key a role resolved to, so the page can
/// point at the thing to change rather than at a field nobody set.
///
/// The order is the resolver's own (`LlmConfig::role`): the role's override,
/// then the preset a `provider:model` prefix names, then the shared `[llm]`
/// key, then the preset. Getting it wrong would send an operator to a field
/// whose value is not the one in force.
fn key_path(llm: &crate::config::LlmConfig, role: crate::config::Role) -> &'static str {
    use crate::config::Role;
    let (section_env, model) = match role {
        Role::Emitter => (&llm.emitter.api_key_env, &llm.emitter.model),
        Role::Summarizer => (&llm.summarizer.api_key_env, &llm.summarizer.model),
    };
    if section_env.is_some() {
        return match role {
            Role::Emitter => "llm.emitter.api_key_env",
            Role::Summarizer => "llm.summarizer.api_key_env",
        };
    }
    if has_prefix(model) {
        return match role {
            Role::Emitter => "llm.emitter.model",
            Role::Summarizer => "llm.summarizer.model",
        };
    }
    if llm.api_key_env.is_some() {
        return "llm.api_key_env";
    }
    if llm.provider.is_some() || llm.base_url.is_some() {
        return "llm.provider";
    }
    "llm.api_key_env"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_listed_path_may_be_written() {
        assert!(field_of(Owner::Config, "llm.provider").is_some());
        assert!(field_of(Owner::Config, "whatsapp.phone_number_id").is_some());
        // Not on the page, so not writable through it — including the keys
        // a bot's entry must never carry.
        assert!(field_of(Owner::Bot, "serve.listen").is_none());
        assert!(field_of(Owner::Bot, "http.listen").is_none());
        assert!(field_of(Owner::Config, "anything.else").is_none());
    }

    /// UI-2. One Save writes one file: every field of a section has the
    /// section's one owner, so a section never needs two writes that could
    /// half succeed.
    #[test]
    fn every_section_writes_one_file() {
        for section in SECTIONS {
            let first = section.fields.first().expect("a section has a field").owner;
            for field in section.fields {
                assert_eq!(field.owner, first, "{} in {}", field.path, section.title);
            }
        }
    }

    /// S5k. Every bot field is a key a `[[bots]]` entry takes (`BotSection` refuses unknown keys),
    /// with a value of the field's kind: the page cannot offer a bot control whose save the
    /// loader refuses.
    #[test]
    fn every_bot_field_is_a_key_a_bots_entry_accepts() {
        let mut seen = 0;
        for field in fields().filter(|f| f.owner == Owner::Bot) {
            let value = match field.kind {
                Kind::Flag => "true",
                Kind::List | Kind::ModuleRefs => "[\"a\"]",
                Kind::Number => "1",
                _ => "\"a\"",
            };
            let text = format!("[[bots]]\nid = \"x\"\n{} = {value}\n", field.path);
            let parsed = AppConfig::parse(&text).unwrap_or_else(|e| panic!("{}: {e}", field.path));
            assert_eq!(parsed.bots.len(), 1, "{}", field.path);
            seen += 1;
        }
        assert_eq!(
            seen, 10,
            "name, model, persona, persona_text, modules, flow, rest_flow, whatsapp_numbers, \
             telegram_token_env, web"
        );
    }

    /// U-D3. What left the page is not writable through it either.
    #[test]
    fn the_fields_the_page_dropped_are_not_writable() {
        for owner in [Owner::Config, Owner::Bot] {
            assert!(field_of(owner, "engine.worker_slots").is_none());
            assert!(field_of(owner, "groups").is_none());
        }
        // rest_flow moved to the Flows tab and kept its entry.
        assert!(field_of(Owner::Config, "library.rest_flow").is_some());
    }

    #[test]
    fn a_choice_field_offers_the_values_the_config_accepts() {
        let auth = field_of(Owner::Config, "serve.auth").expect("the field");
        assert_eq!(auth.choices, &["shared", "jwt"]);
    }

    /// config.toml's WhatsApp account is the one in use, and its keys are named.
    #[test]
    fn the_process_s_own_whatsapp_keys_are_named() {
        let base_text = "[llm]\nprovider = \"ollama\"\n\
             [whatsapp]\nphone_number_id = \"1\"\naccess_token_env = \"WA_TOKEN\"\n\
             app_secret_env = \"WA_SECRET\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        for (name, path) in [
            ("WA_TOKEN", "whatsapp.access_token_env"),
            ("WA_SECRET", "whatsapp.app_secret_env"),
        ] {
            let found = named
                .iter()
                .find(|r| r.name == name)
                .unwrap_or_else(|| panic!("{name} is named: {named:?}"));
            assert_eq!(found.path, path);
        }
    }

    /// Telegram plan T5: each bot's Telegram token is named on the Keys tab under the bot, and
    /// `local`'s under `[telegram]`; the page's Telegram fields are config.toml's.
    #[test]
    fn each_bot_s_telegram_token_is_named() {
        let base_text = "[llm]\nprovider = \"ollama\"\n\
             [[bots]]\nid = \"sales\"\ntelegram_token_env = \"TG_SALES\"\n\
             [[bots]]\nid = \"returns\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        let found: Vec<(&str, &str)> = named
            .iter()
            .filter(|r| r.name.starts_with("TG_"))
            .map(|r| (r.name.as_str(), r.path.as_str()))
            .collect();
        assert_eq!(found, [("TG_SALES", "bots.sales.telegram_token_env")]);

        let local_text = "[llm]\nprovider = \"ollama\"\n[telegram]\ntoken_env = \"TG_LOCAL\"\n";
        let local = AppConfig::parse(local_text).expect("parses");
        assert!(variables_named(&local, local_text)
            .iter()
            .any(|r| r.name == "TG_LOCAL" && r.path == "telegram.token_env"));
        for path in ["http.public_url", "telegram.token_env", "telegram.api_base"] {
            assert!(field_of(Owner::Config, path).is_some(), "{path}");
        }
    }

    /// U-D4: the test chat's classifier key, listed though no config names it.
    #[test]
    fn the_test_chat_names_its_classifier_key() {
        let listed = test_chat_variables();
        assert!(listed
            .iter()
            .any(|r| r.name == "OPENROUTER_API_KEY" && r.used_for == "test chat classifier (Jev)"));
    }

    #[test]
    fn the_variables_listed_are_the_ones_the_config_names() {
        // S5j: the signing keys and the WhatsApp account are config.toml's own.
        let base_text = "[llm]\nprovider = \"openrouter\"\napi_key_env = \"MY_KEY\"\n\
             [serve]\nauth = \"shared\"\ntoken_env = \"MY_SOCKET_TOKEN\"\n\
             [auth]\nsigning_key_envs = [\"ACME_NOW\", \"ACME_BEFORE\"]\n\
             [whatsapp]\nphone_number_id = \"1\"\naccess_token_env = \"ACME_WA_TOKEN\"\n\
             app_secret_env = \"ACME_WA_SECRET\"\nsession_salt_env = \"ACME_WA_SALT\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        let names: Vec<&str> = named.iter().map(|r| r.name.as_str()).collect();

        assert!(names.contains(&"MY_KEY"), "{names:?}");
        assert!(names.contains(&"MY_SOCKET_TOKEN"), "{names:?}");
        assert!(names.contains(&"ACME_WA_SECRET"), "{names:?}");
        // The rotation is described rather than just listed twice.
        let current = named
            .iter()
            .find(|r| r.name == "ACME_NOW")
            .expect("current");
        assert!(current.used_for.contains("current"), "{current:?}");
        assert_eq!(current.used_for, "the current signing key");
        let previous = named
            .iter()
            .find(|r| r.name == "ACME_BEFORE")
            .expect("previous");
        assert!(previous.used_for.contains("previous"), "{previous:?}");
    }

    /// T1.1. Every entry says where it is named — what turns a list of
    /// variables into something an operator can act on without opening a file.
    #[test]
    fn every_reference_carries_its_path() {
        let base_text = "[llm]\nprovider = \"openrouter\"\napi_key_env = \"MY_KEY\"\n\
             [auth]\nsigning_key_envs = [\"ACME_NOW\"]\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);

        let process = named.iter().find(|r| r.name == "MY_KEY").expect("the key");
        assert_eq!(process.path, "llm.api_key_env");

        let theirs = named.iter().find(|r| r.name == "ACME_NOW").expect("theirs");
        assert_eq!(theirs.path, "auth.signing_key_envs");
    }

    /// S5j. A bot's `provider:model` picks a provider, and a provider brings a
    /// key variable with it. Missing it would leave the bot's real key in no
    /// row at all, on a bot that cannot make a single request.
    #[test]
    fn a_bot_that_picks_its_provider_in_its_model_names_a_key() {
        let base_text = "[llm]\napi_key_env = \"HOUSE_KEY\"\n\
             [[bots]]\nid = \"acme\"\nmodel = \"mistral:mistral-small-latest\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        // The row points at the control that actually chose it.
        let theirs = named
            .iter()
            .find(|r| r.path == "bots.acme.model")
            .expect("acme names a key through the prefix");
        assert_eq!(theirs.name, "MISTRAL_API_KEY");
    }

    /// S5j. A bot with no model, or one on config.toml's own provider, runs on
    /// config.toml's key, already listed: it names no key of its own.
    #[test]
    fn a_bot_without_a_model_names_no_key_of_its_own() {
        let base_text = "[llm]\nprovider = \"openrouter\"\napi_key_env = \"HOUSE_KEY\"\n\
             [[bots]]\nid = \"plain\"\n\
             [[bots]]\nid = \"same\"\nmodel = \"house/other-model\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        assert!(
            !named.iter().any(|r| r.path.starts_with("bots.")),
            "{named:?}"
        );
        assert!(named.iter().any(|r| r.name == "HOUSE_KEY"), "{named:?}");
    }

    /// The prefix beats `[llm] api_key_env` in the resolver, so it has to
    /// beat it here too — otherwise the page names a variable whose value
    /// is not the one the call is made with.
    #[test]
    fn a_prefix_outranks_the_shared_key_the_way_the_resolver_does() {
        let base_text =
            "[llm]\napi_key_env = \"HOUSE_KEY\"\n[llm.emitter]\nmodel = \"mistral:m\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        let emitter = named
            .iter()
            .find(|r| r.used_for.contains("emitter"))
            .expect("the emitter's key");
        assert_eq!(emitter.name, "MISTRAL_API_KEY");
        assert_eq!(emitter.path, "llm.emitter.model");
    }

    /// A local server needs no key, so naming one on the page would be a
    /// box nobody has to fill in and everybody would try to.
    #[test]
    fn a_local_provider_names_no_key() {
        let base_text = "[llm]\nprovider = \"ollama\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        let names: Vec<&str> = named.iter().map(|r| r.name.as_str()).collect();
        assert!(
            !names.iter().any(|n| n.contains("API_KEY")),
            "a local provider asked for a key: {names:?}"
        );
    }

    /// Page plan O3: a field the page lets a bot set for itself is a key its entry may carry
    /// (`BOT_OVERRIDES`), and a field it does not is not one, so the page never offers a bot a
    /// control the loader refuses, nor hides one it accepts.
    #[test]
    fn every_override_path_is_a_bot_override_and_no_shared_one_is() {
        let mut overrides = 0;
        for field in fields() {
            let listed = crate::bots::BOT_OVERRIDES.contains(&field.path);
            match field.per_bot {
                PerBot::Override => {
                    assert_eq!(field.owner, Owner::Config, "{}", field.path);
                    assert!(
                        listed,
                        "{} is Override but not in BOT_OVERRIDES",
                        field.path
                    );
                    overrides += 1;
                }
                PerBot::Shared => {
                    assert!(!listed, "{} is in BOT_OVERRIDES but Shared", field.path);
                }
            }
        }
        assert_eq!(
            overrides, 13,
            "provider, endpoint, key variable, chat.elements, six chat labels, router.enabled, \
             engine.serve_worker_slots, memory.window_turns"
        );
    }

    /// Page plan 3f: a bot field that stands in for a Shared one names a config.toml field the
    /// page draws, so the bot's page can show the Shared value beside the bot's own.
    #[test]
    fn a_bot_field_standing_in_for_a_shared_one_names_a_drawn_field() {
        let standing: Vec<(&str, &str)> = fields()
            .filter_map(|f| f.shared.map(|shared| (f.path, shared)))
            .collect();
        for (path, shared) in &standing {
            assert!(
                fields().any(|f| f.owner == Owner::Bot && f.path == *path),
                "{path}"
            );
            assert!(
                field_of(Owner::Config, shared).is_some(),
                "{path} -> {shared}"
            );
        }
        assert!(
            standing.contains(&("model", "llm.emitter.model")),
            "{standing:?}"
        );
        assert!(
            standing.contains(&("persona", "library.persona")),
            "{standing:?}"
        );
    }

    /// Page plan 3b (O3): `variables_named` builds each bot through `bot_app`, so a bot's own
    /// `llm.api_key_env` is named at `bots.<id>.llm.api_key_env`; a bot on Shared's key names
    /// none of its own.
    #[test]
    fn a_bot_s_own_key_variable_is_named_at_its_entry_path() {
        let base_text = "[llm]\nprovider = \"openrouter\"\napi_key_env = \"HOUSE_KEY\"\n\
             [[bots]]\nid = \"sales\"\nllm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"\n\
             [[bots]]\nid = \"returns\"\n";
        let base = AppConfig::parse(base_text).expect("parses");
        let named = variables_named(&base, base_text);
        let own: Vec<(&str, &str)> = named
            .iter()
            .filter(|r| r.path.starts_with("bots."))
            .map(|r| (r.name.as_str(), r.path.as_str()))
            .collect();
        assert_eq!(
            own,
            [("NS_BOT_SALES_LLM_KEY", "bots.sales.llm.api_key_env")],
            "{named:?}"
        );
        assert!(
            named
                .iter()
                .any(|r| r.name == "HOUSE_KEY" && r.path == "llm.api_key_env"),
            "{named:?}"
        );
    }
}
