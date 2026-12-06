//! What the page may change, and what each field means.
//!
//! A curated list rather than "edit any key you like". Three reasons, and
//! the third is the one that matters: a named list can be rendered as a form
//! with the right control and the right help text; it can be validated per
//! field instead of per file; and it cannot be used to write a key the
//! config does not read, which is how a settings page ends up with settings
//! that quietly do nothing.
//!
//! A field is a dotted path into the document ([`super::document`]), so
//! adding one is a line here and nothing else.

use super::secrets::Reference;
use crate::config::AppConfig;

/// Which control the page draws, and what the value must parse as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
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
    /// whatever the company defines inline rather than replacing it.
    ModuleRefs,
}

/// Which file a field writes.
///
/// Not the overlay loader's notion of process-owned (`tenant::PROCESS_OWNED`,
/// seven keys a company file in `tenants/` may never set; these pages still
/// write those files until S5): most `Process` fields here are the value in
/// `config.toml` that every company file inherits unless it says otherwise. The allowlist is keyed by (owner, path), so the same path
/// can be both: `llm.provider` as the company's own choice and as the
/// default under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Owner {
    /// `config.toml`.
    Process,
    /// The chosen company's `tenants/<id>.toml`. With no `tenants/` at all
    /// the process runs one company from `config.toml`, and these write
    /// there.
    Company,
}

/// The shell's tab a section is drawn on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Tab {
    Flows,
    Bot,
    Connectors,
    Advanced,
}

/// When a section is drawn at all: some values only matter with companies
/// (the defaults they inherit), some only without (the process's database,
/// which every company added from the page replaces with its own).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Shown {
    Always,
    /// Only while `tenants/` holds a company.
    Companies,
    /// Only while it holds none.
    NoCompany,
}

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Field {
    /// Which file this writes; with `path`, the allowlist's key.
    pub(crate) owner: Owner,
    /// The dotted path this writes, e.g. `llm.emitter.model`.
    pub(crate) path: &'static str,
    pub(crate) label: &'static str,
    pub(crate) kind: Kind,
    /// Shown under the control. Says what the setting *does*, not what it
    /// is called.
    pub(crate) help: &'static str,
    /// For [`Kind::Choice`].
    pub(crate) choices: &'static [&'static str],
    /// What the config does when this is left empty.
    pub(crate) default: &'static str,
}

/// One block of a tab. A field's tab is its section's; every field of a
/// section has one owner, so one Save writes one file.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Section {
    pub(crate) tab: Tab,
    pub(crate) shown: Shown,
    pub(crate) title: &'static str,
    pub(crate) note: &'static str,
    pub(crate) fields: &'static [Field],
}

const P: Owner = Owner::Process;
const C: Owner = Owner::Company;

const fn field(
    owner: Owner,
    path: &'static str,
    label: &'static str,
    kind: Kind,
    help: &'static str,
    default: &'static str,
) -> Field {
    Field {
        owner,
        path,
        label,
        kind,
        help,
        choices: &[],
        default,
    }
}

const fn choice(
    owner: Owner,
    path: &'static str,
    label: &'static str,
    choices: &'static [&'static str],
    help: &'static str,
    default: &'static str,
) -> Field {
    Field {
        owner,
        path,
        label,
        kind: Kind::Choice,
        help,
        choices,
        default,
    }
}

const MODEL_HELP: &str = "The model that chooses the actions and writes the reply, so the choice \
     that decides how good the agent is. A turn that acts and then answers costs two calls to it \
     unless `llm.act_and_answer` is on, which it is not by default.";

/// The model as `config.toml` holds it: the process's own with no company,
/// the default every company inherits with some.
const PROCESS_MODEL: &[Field] = &[
    field(
        P,
        "llm.provider",
        "Provider",
        Kind::Text,
        "A preset name: openrouter, ollama, lmstudio, groq, openai, mistral, \
         llamacpp. It supplies the endpoint, the key's variable name, a default \
         model and the provider's rate limit.",
        "openrouter",
    ),
    field(
        P,
        "llm.base_url",
        "Endpoint",
        Kind::Text,
        "Spelled out, when the provider is not one of the presets. Anything \
         speaking OpenAI-style /v1/chat/completions with function tools works.",
        "the preset's",
    ),
    field(
        P,
        "llm.api_key_env",
        "API key variable",
        Kind::EnvName,
        "The name of the variable holding the provider key, not the key.",
        "the preset's",
    ),
    field(
        P,
        "llm.emitter.model",
        "Model",
        Kind::Text,
        MODEL_HELP,
        "the provider's default",
    ),
];

const ENV_OVERRIDE: &str = "The key itself is never here: a field names a variable and the Keys \
     tab gives it its value. NS_PROVIDER and NS_MODEL, when set in the environment ns-app starts \
     with, override the provider and the model for every company.";

/// Every field the page may write, by tab. The order is the order drawn.
pub(crate) const SECTIONS: &[Section] = &[
    // ---- Bot ----
    Section {
        tab: Tab::Bot,
        shown: Shown::Companies,
        title: "Model",
        note: "Left empty, this company runs on the provider, key and model under Advanced, \
               which every company inherits. Filling any of it in gives it its own, \
               including its own quota if the key is its alone. The key itself is never \
               here: a field names a variable and the Keys tab gives it its value. \
               NS_PROVIDER and NS_MODEL, when set in the environment ns-app starts with, \
               override the provider and the model for every company.",
        fields: &[
            field(
                C,
                "llm.provider",
                "Provider",
                Kind::Text,
                "A preset name (openrouter, ollama, lmstudio, groq, openai, mistral, \
                 llamacpp). Naming one here points this company's calls somewhere else \
                 entirely, key included.",
                "the process's",
            ),
            field(
                C,
                "llm.base_url",
                "Endpoint",
                Kind::Text,
                "Spelled out, when the provider is not one of the presets.",
                "the process's",
            ),
            field(
                C,
                "llm.api_key_env",
                "API key variable",
                Kind::EnvName,
                "The name of the variable holding this company's provider key, not the \
                 key. A variable another company also names is a shared quota and a \
                 shared throttle, and the Keys tab says which.",
                "the process's",
            ),
            field(
                C,
                "llm.emitter.model",
                "Model",
                Kind::Text,
                MODEL_HELP,
                "the process's",
            ),
        ],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::NoCompany,
        title: "Model",
        note: ENV_OVERRIDE,
        fields: PROCESS_MODEL,
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Always,
        title: "Persona",
        note: "What the agent is, in its own words; every turn carries it. Either a shared \
               persona from the library, named rather than copied so a correction reaches \
               every company using it, or text of its own.",
        fields: &[
            field(
                C,
                "library.persona",
                "Shared persona",
                Kind::PersonaRef,
                "One of personas/. If the same file also writes its own text, the own text \
                 wins and the shared one sits unused.",
                "none",
            ),
            field(
                C,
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
        shown: Shown::Always,
        title: "Modules",
        note: "Shared files of tools in modules/. They add to whatever the company defines \
               for itself: this company also has X, rather than only X.",
        fields: &[field(
            C,
            "library.modules",
            "Shared modules",
            Kind::ModuleRefs,
            "Editing one below changes it for every company that names it, and says which.",
            "none",
        )],
    },
    Section {
        tab: Tab::Bot,
        shown: Shown::Always,
        title: "Buttons and forms",
        note: "Replies may carry buttons, choice lists and forms the engine decides: Confirm and                Cancel before an action that cannot be undone, Continue and Not now for a paused                flow, and a form for a flow's details that have an input type. The web chat draws                them; WhatsApp gets text for now. The test chat always shows them.",
        fields: &[
            field(
                C,
                "chat.elements",
                "Show buttons and forms",
                Kind::Flag,
                "Off: every reply is text and every answer is read as text. Once on, a                  conversation that has shown a button cannot be opened by a build from before                  the buttons existed, so going back to one means keeping those conversations                  closed.",
                "off",
            ),
            field(
                C,
                "chat.labels.confirm",
                "Confirm",
                Kind::Text,
                "The button that does an action that cannot be undone. At most 20 characters.",
                "Confirm",
            ),
            field(
                C,
                "chat.labels.cancel",
                "Cancel",
                Kind::Text,
                "The button that leaves it undone. At most 20 characters.",
                "Cancel",
            ),
            field(
                C,
                "chat.labels.continue",
                "Continue",
                Kind::Text,
                "The button that goes back to a paused flow. At most 20 characters.",
                "Continue",
            ),
            field(
                C,
                "chat.labels.not_now",
                "Not now",
                Kind::Text,
                "The button that leaves the paused flow paused. At most 20 characters.",
                "Not now",
            ),
            field(
                C,
                "chat.labels.choose",
                "Choose",
                Kind::Text,
                "The button that opens a choice list on WhatsApp. At most 20 characters.",
                "Choose",
            ),
            field(
                C,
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
               process's, shared by every company: there is one socket.",
        fields: &[
            field(
                P,
                "serve.listen",
                "Listen on",
                Kind::Text,
                "host:port. Loopback unless you also allow remote.",
                "127.0.0.1:7375",
            ),
            field(
                P,
                "serve.token_env",
                "Shared token variable",
                Kind::EnvName,
                "The variable holding the one token every client presents. Read only \
                 under `shared` (Advanced).",
                "NS_SERVE_TOKEN",
            ),
            field(
                P,
                "serve.max_connections",
                "Connections at once",
                Kind::Number,
                "Machine-wide. The next one is closed as it is accepted.",
                "8",
            ),
            field(
                P,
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
               webhook. The process's, shared by every company. Leave the address empty and \
               it is never opened.",
        fields: &[
            field(
                P,
                "http.listen",
                "Listen on",
                Kind::Text,
                "host:port, or empty for not at all.",
                "not opened",
            ),
            field(
                P,
                "http.origins",
                "Browser origins allowed",
                Kind::List,
                "One per line. `*` for a widget embedded on customer sites whose domains \
                 you do not know. Empty means no cross-origin page may open a window.",
                "none",
            ),
            field(
                P,
                "http.reply_timeout_ms",
                "Wait for a reply (ms)",
                Kind::Number,
                "How long POST /v1/messages holds a request open before it answers 504. \
                 The turn keeps running either way.",
                "120000",
            ),
            field(
                P,
                "http.max_connections",
                "Connections at once",
                Kind::Number,
                "",
                "256",
            ),
            field(
                P,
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
        note: "Fill this in only for a company reachable on WhatsApp. The account is the \
               company's; the endpoint deliveries arrive on is the process's (below).",
        fields: &[
            field(
                C,
                "whatsapp.phone_number_id",
                "Business phone number id",
                Kind::Text,
                "Meta's id for the business number. The only thing in a delivery that \
                 says which company it is for, and it is inside the signed payload.",
                "unset",
            ),
            field(
                C,
                "whatsapp.access_token_env",
                "Access token variable",
                Kind::EnvName,
                "The variable holding the token replies are sent with.",
                "unset",
            ),
            field(
                C,
                "whatsapp.app_secret_env",
                "App secret variable",
                Kind::EnvName,
                "The variable holding the secret Meta signs deliveries with.",
                "unset",
            ),
            field(
                C,
                "whatsapp.session_salt_env",
                "Session salt variable",
                Kind::EnvName,
                "The variable holding the salt customer ids are hashed under, so a phone \
                 number never becomes a session id. Per company, so the same person at \
                 two companies is two unrelated subjects.",
                "unset",
            ),
        ],
    },
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "WhatsApp: the endpoint",
        note: "The process's, shared by every company: deliveries for all of them arrive on \
               the one HTTP endpoint.",
        fields: &[
            field(
                P,
                "http.seen_path",
                "Answered-messages file",
                Kind::Text,
                "Where platform message ids are remembered, so a webhook retry after a \
                 restart is still a retry and not a second turn. Empty keeps them in \
                 memory only.",
                "ns-webhooks-seen.tsv",
            ),
            field(
                P,
                "http.whatsapp_verify_token_env",
                "Verify token variable",
                Kind::EnvName,
                "The variable holding the token Meta echoes during its one-off \
                 verification. One per process, because the endpoint is.",
                "unset",
            ),
        ],
    },
    // `[datastore]` and `[router]` may be set in a company file: neither is in `tenant::PROCESS_OWNED`,
    // and its `[datastore]` is laid over config.toml's key by key (`tenant::datastore_of`). At runtime
    // every bot reads config.toml's one `[datastore]` (S3).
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
                C,
                "datastore.url",
                "Index service address",
                Kind::Text,
                "http(s)://host:port. Empty: no catalogue, and the whole section is removed.",
                "unset",
            ),
            field(
                C,
                "datastore.key_env",
                "Search key variable",
                Kind::EnvName,
                "The key the chatbot searches with.",
                "NS_DATASTORE_KEY",
            ),
            field(
                C,
                "datastore.import_key_env",
                "Import key variable",
                Kind::EnvName,
                "The key the importer writes with; read by the importer only. Not the search key.",
                "NS_DATASTORE_IMPORT_KEY",
            ),
            field(
                C,
                "datastore.index_prefix",
                "Index prefix",
                Kind::Text,
                "What every index name of this company starts with. Two companies on one \
                 prefix are refused at startup.",
                "the company id",
            ),
            field(
                C,
                "datastore.info",
                "Information index",
                Kind::Flag,
                "Also search the shop's information pages (search_info).",
                "on",
            ),
            field(
                C,
                "datastore.keep_sold_days",
                "Keep sold items (days)",
                Kind::Number,
                "How long a sold piece stays findable as sold.",
                "7",
            ),
            field(
                C,
                "datastore.quick_every",
                "Quick sync every",
                Kind::Text,
                "A duration such as 90s, 5m or 2h.",
                "1m",
            ),
            field(
                C,
                "datastore.compare_every",
                "Compare with the shop every",
                Kind::Text,
                "A duration such as 90s, 5m or 2h.",
                "30m",
            ),
            field(
                C,
                "datastore.full_sync_at",
                "Full sync at",
                Kind::Text,
                "A time of day, HH:MM.",
                "01:00",
            ),
            choice(
                C,
                "datastore.source.kind",
                "Shop",
                &["prestashop"],
                "The shop the importer reads.",
                "required",
            ),
            field(
                C,
                "datastore.source.url",
                "Shop address",
                Kind::Text,
                "The shop's web service address.",
                "required",
            ),
            field(
                C,
                "datastore.source.key_env",
                "Shop key variable",
                Kind::EnvName,
                "The shop's web service key.",
                "required",
            ),
            field(
                C,
                "datastore.source.currency",
                "Currency",
                Kind::Text,
                "Three letters, e.g. CZK.",
                "required",
            ),
            field(
                C,
                "datastore.source.page_url",
                "Product page address",
                Kind::Text,
                "How a product's page address is built from the shop's.",
                "required",
            ),
            field(
                C,
                "datastore.source.order_lines",
                "Read order lines",
                Kind::Flag,
                "Also read sold quantities from the shop's orders.",
                "off",
            ),
            field(
                C,
                "datastore.source.stock_list_every",
                "Stock list every",
                Kind::Text,
                "A duration such as 90s, 5m or 2h.",
                "the importer's",
            ),
            choice(
                C,
                "datastore.live_stock.kind",
                "Live stock check: shop",
                &["prestashop"],
                "Where stock is checked at answer time. Empty: the shop above, with its key.",
                "the shop above",
            ),
            field(
                C,
                "datastore.live_stock.url",
                "Live stock check: address",
                Kind::Text,
                "Needed when a live stock shop is chosen.",
                "the shop above",
            ),
            field(
                C,
                "datastore.live_stock.key_env",
                "Live stock check: key variable",
                Kind::EnvName,
                "Needed when a live stock shop is chosen.",
                "the shop above",
            ),
            field(
                C,
                "router.enabled",
                "Route turns by tier",
                Kind::Flag,
                "On: a turn read as chat is not offered search_products, get_product and \
                 search_info. Off: the catalogue tools are offered on every turn.",
                "on",
            ),
        ],
    },
    // `[pointer]` is the company's: each company's tools are built from its own config.
    Section {
        tab: Tab::Connectors,
        shown: Shown::Always,
        title: "Pointer",
        note: "The pointer agent on another machine, offered as tools. NS_POINTER_ADDR, when \
               set in the environment ns-app starts with, wins over the address here.",
        fields: &[
            field(
                C,
                "pointer.addr",
                "Agent address",
                Kind::Text,
                "host:port of the agent. Empty: no pointer, and the whole section is removed.",
                "unset",
            ),
            field(
                C,
                "pointer.token_env",
                "Token variable",
                Kind::EnvName,
                "The variable holding the agent's token. Startup refuses an address with no token.",
                "NS_POINTER_TOKEN",
            ),
            field(
                C,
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
        shown: Shown::Companies,
        title: "The model every company inherits",
        note: "config.toml's model. A company whose Bot tab leaves its model empty runs on \
               this. NS_PROVIDER and NS_MODEL, when set in the environment ns-app starts \
               with, override it for every company.",
        fields: PROCESS_MODEL,
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Companies,
        title: "The persona every company inherits",
        note: "config.toml's persona. A company whose Bot tab names no persona of its own \
               runs on this.",
        fields: &[field(
            P,
            "persona.text",
            "Persona",
            Kind::Paragraph,
            "What the agent is, in its own words.",
            "empty",
        )],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Serving",
        note: "config.toml. How callers prove who they are is the process's, for every \
               company; the other two are defaults a company file may override by hand.",
        fields: &[
            choice(
                P,
                "serve.auth",
                "How a client proves who it is",
                &["shared", "jwt"],
                "`shared` is one token for everyone and proves nothing, so it is refused \
                 off loopback and `ns-app serve` refuses more than one company under it. \
                 `jwt` is a signed token per person, verified against each company's own \
                 signing keys.",
                "shared",
            ),
            field(
                P,
                "engine.serve_worker_slots",
                "Turns at once, per company",
                Kind::Number,
                "Under `ns-app serve`, how many of one company's conversations may be \
                 mid-turn together. What a slot overlaps is waiting, so more of them is \
                 close to free.",
                "4",
            ),
            field(
                P,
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
        shown: Shown::NoCompany,
        title: "Database",
        note: "config.toml. Every company added from this page gets its own file instead.",
        fields: &[field(
            P,
            "store.path",
            "Database",
            Kind::Text,
            "The event log, which is the only history the engine has.",
            "ns.sqlite",
        )],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Companies,
        title: "This company",
        note: "Its own file in tenants/.",
        fields: &[
            field(
                C,
                "store.path",
                "Database",
                Kind::Text,
                "Its own file; Add company writes ns-<id>.sqlite. Left empty it is the \
                 process's database, and two companies on one file are refused at startup, \
                 naming both.",
                "the process's",
            ),
            field(
                C,
                "engine.serve_worker_slots",
                "Turns at once",
                Kind::Number,
                "How many of this company's conversations may be mid-turn together under \
                 `ns-app serve`.",
                "the process's",
            ),
        ],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Credentials",
        note: "Read only under `jwt`. A company signs its own tokens. Two variables mean a \
               rotation is in progress: the first is what tokens are signed with now, the \
               second the key it replaced, still accepted until everything minted under it \
               expires.",
        fields: &[
            field(
                C,
                "auth.signing_key_envs",
                "Signing key variables",
                Kind::List,
                "One per line, current first.",
                "none",
            ),
            field(
                C,
                "auth.iat_floor",
                "Refuse tokens issued before (unix seconds)",
                Kind::Number,
                "This company's way of revoking everything minted up to a breach, without \
                 a revocation list. 0 means no floor.",
                "0",
            ),
        ],
    },
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Shared flow",
        note: "The older way to run one flow from the shared flows/. A company's own flows \
               (the Flows tab) replace it, and startup refuses a company that has both. \
               With no company it is the only way the process runs a flow.",
        fields: &[field(
            C,
            "library.flow",
            "Flow",
            Kind::Text,
            "One of flows/. Its newest version runs; the agent is offered only the tools \
             the flow names. Empty: no flow.",
            "none",
        )],
    },
    // `[recall]` is read by each engine (`factory.rs`, the engine's `recall_hybrid`); `[models]` is the
    // one local model service this machine runs, which a company file may not set
    // (`tenant::PROCESS_OWNED`).
    Section {
        tab: Tab::Advanced,
        shown: Shown::Always,
        title: "Recall",
        note: "How the bot finds what was said before. The hybrid path is read only on Task \
               and Deep turns.",
        fields: &[
            field(
                C,
                "recall.hybrid",
                "Hybrid recall",
                Kind::Flag,
                "Embeddings and a reranker beside the word search. Inert without an encoder: \
                 the local model service (below) or the provider.",
                "off",
            ),
            choice(
                C,
                "recall.encoder",
                "Encoder",
                &["local", "remote"],
                "local: the model service on this machine. remote: the [llm] provider, which \
                 then receives every stored fact, message and reply to embed.",
                "local",
            ),
            field(
                C,
                "recall.embed_model",
                "Embedding model",
                Kind::Text,
                "Recorded beside every stored vector; changing it invalidates the index.",
                "bge-m3",
            ),
            field(
                C,
                "recall.rerank_model",
                "Rerank model",
                Kind::Text,
                "The provider's reranker id. Required with the remote encoder.",
                "unset",
            ),
            field(
                C,
                "recall.coarse_k",
                "Candidates per arm",
                Kind::Number,
                "Before rank fusion. More is not better here: measured, past ten it misses more.",
                "10",
            ),
            field(
                C,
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
        note: "config.toml's: the one model service this machine runs, for every company.",
        fields: &[
            field(
                P,
                "models.enabled",
                "Use the local model service",
                Kind::Flag,
                "The scorer and the local encoder. Off: neither is built.",
                "off",
            ),
            field(
                P,
                "models.base_url",
                "Address",
                Kind::Text,
                "Where it listens.",
                "http://127.0.0.1:7374",
            ),
            field(
                P,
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
        shown: Shown::Always,
        title: "Rest flow",
        note: "Test chat only: ns-app runs one flow, so it has nothing to rest between yet.",
        fields: &[field(
            C,
            "library.rest_flow",
            "Rest flow",
            Kind::Text,
            "One of this company's own flows: where the conversation sits when no other \
             flow is on, and where a flow's edge to \"rest\" leads. Empty: the general bot.",
            "the general bot",
        )],
    },
];

/// The field this owner may write at this path, or nothing: the server's
/// allowlist as well as its lookup. A path no section drew a control for is
/// a caller writing keys of its own choosing, and is refused.
pub(crate) fn field_of(owner: Owner, path: &str) -> Option<&'static Field> {
    SECTIONS
        .iter()
        .flat_map(|s| s.fields.iter())
        .find(|f| f.owner == owner && f.path == path)
}

/// Every field, in drawing order.
pub(crate) fn fields() -> impl Iterator<Item = &'static Field> {
    SECTIONS.iter().flat_map(|s| s.fields.iter())
}

/// Every variable this configuration names, and what it is for.
///
/// Built by reading the config rather than by listing the environment: a
/// page that showed every variable on the machine would be a way to learn
/// what else is running on it.
pub(crate) fn variables_named(
    base: &AppConfig,
    companies: &[(String, AppConfig)],
) -> Vec<Reference> {
    let mut named: Vec<Reference> = Vec::new();
    let mut note = |name: Option<&str>, what: &str, path: &str, company: Option<&str>| {
        if let Some(name) = name.map(str::trim).filter(|n| !n.is_empty()) {
            named.push(Reference {
                name: name.to_string(),
                used_for: what.to_string(),
                company: company.map(str::to_string),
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
                        None,
                    );
                }
            }
        }
        // A config too broken to resolve roles still names a key.
        Err(_) => note(
            base.llm.api_key_env.as_deref(),
            "the provider key",
            "llm.api_key_env",
            None,
        ),
    }
    if base.serve.auth == crate::config::AuthMode::Shared {
        note(
            Some(&base.serve.token_env),
            "the shared socket token",
            "serve.token_env",
            None,
        );
    }
    note(
        Some(&base.http.whatsapp_verify_token_env),
        "the WhatsApp verification token",
        "http.whatsapp_verify_token_env",
        None,
    );
    // With no company the process is the one company, and its WhatsApp account is in config.toml.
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
            (
                &whatsapp.session_salt_env,
                "the WhatsApp session salt",
                "whatsapp.session_salt_env",
            ),
        ] {
            note(Some(name), what, path, None);
        }
    }
    if let Some(pointer) = &base.pointer {
        note(
            Some(&pointer.token_env),
            "the pointer agent's token",
            "pointer.token_env",
            None,
        );
    }
    // Resolved by the caller the way the runtime resolves it (`AppConfig.datastore` is not read by
    // serde): config.toml's own only while there is no company, each company's merged with it.
    if let Some(datastore) = &base.datastore {
        for (name, what, path) in datastore_keys(datastore) {
            note(Some(&name), what, path, None);
        }
    }

    for (id, company) in companies {
        if let Some(pointer) = &company.pointer {
            note(
                Some(&pointer.token_env),
                &format!("{id}'s pointer agent token"),
                "pointer.token_env",
                Some(id),
            );
        }
        if let Some(datastore) = &company.datastore {
            for (name, what, path) in datastore_keys(datastore) {
                note(Some(&name), &format!("{id}'s {what}"), path, Some(id));
            }
        }
        for (index, env) in company.auth.signing_key_envs.iter().enumerate() {
            let which = if index == 0 { "current" } else { "previous" };
            note(
                Some(env),
                &format!("{id}'s {which} signing key"),
                "auth.signing_key_envs",
                Some(id),
            );
        }
        if let Some(whatsapp) = &company.whatsapp {
            note(
                Some(&whatsapp.access_token_env),
                &format!("{id}'s WhatsApp access token"),
                "whatsapp.access_token_env",
                Some(id),
            );
            note(
                Some(&whatsapp.app_secret_env),
                &format!("{id}'s WhatsApp app secret"),
                "whatsapp.app_secret_env",
                Some(id),
            );
            note(
                Some(&whatsapp.session_salt_env),
                &format!("{id}'s WhatsApp session salt"),
                "whatsapp.session_salt_env",
                Some(id),
            );
        }
        for (name, used_for, path) in company_provider_keys(id, &company.llm) {
            note(Some(&name), &used_for, &path, Some(id));
        }
    }
    named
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

/// The variables the admin's own test chat reads, which no config names: the Keys tab lists them
/// anyway, so the one key the test chat needs is not a name to know by heart (U-D4).
///
/// Kept out of [`variables_named`], which is what the config names: a config on a local provider
/// names no key, and that stays true.
pub(crate) fn test_chat_variables() -> Vec<Reference> {
    vec![Reference {
        name: super::try_chat::JEV_KEY_ENV.to_string(),
        used_for: "test chat classifier (Jev)".to_string(),
        company: None,
        path: super::secrets::TEST_CHAT_PATH.to_string(),
    }]
}

/// Which key a company's own `[llm]` reaches for, and nothing more.
///
/// Only what the overlay actually says. A company with no `[llm]` of its own
/// runs on the process's provider and the process's key, and reporting that
/// as *its* key would hang a phantom reference on every company's row — and
/// make a key look shared the moment a second company existed.
fn company_provider_keys(
    id: &str,
    llm: &crate::config::LlmConfig,
) -> Vec<(String, String, String)> {
    if !picks_a_provider(llm) {
        return Vec::new();
    }
    let mut keys: Vec<(String, String, String)> = Vec::new();
    let mut note = |name: String, path: &str| {
        if !name.trim().is_empty() && !keys.iter().any(|(known, _, _)| known == &name) {
            keys.push((name, format!("{id}'s provider key"), path.to_string()));
        }
    };
    match llm.roles() {
        Ok(targets) => {
            for target in targets {
                if !target.local {
                    note(target.api_key_env.clone(), key_path(llm, target.role));
                }
            }
        }
        // Named a provider but no model the resolver can place. The
        // provider still decides the key, and that is the half of it worth
        // showing — the other half is the company's missing model, which the
        // company list reports on its own.
        Err(_) => {
            if let Some(env) = llm.api_key_env.clone() {
                note(env, "llm.api_key_env");
            } else if let Some(preset) = chosen_preset(llm).filter(|p| !p.local) {
                note(preset.api_key_env.to_string(), "llm.provider");
            }
        }
    }
    keys
}

/// Whether this `[llm]` says anything at all about which provider — and so
/// which key variable — its calls use.
///
/// There are four ways to say it and they are easy to count as three. A
/// `provider:model` prefix reads least like a provider choice and is the one
/// that gets missed: miss it and the company's real key appears in no row,
/// can never be seen as shared, and counts as nothing missing on a company
/// that cannot make a single request.
fn picks_a_provider(llm: &crate::config::LlmConfig) -> bool {
    llm.provider.is_some()
        || llm.base_url.is_some()
        || llm.api_key_env.is_some()
        || llm.emitter.api_key_env.is_some()
        || llm.summarizer.api_key_env.is_some()
        || has_prefix(&llm.emitter.model)
        || has_prefix(&llm.summarizer.model)
}

fn has_prefix(model: &Option<String>) -> bool {
    model
        .as_deref()
        .is_some_and(|spec| nsllm::provider::split_model(spec).0.is_some())
}

fn chosen_preset(llm: &crate::config::LlmConfig) -> Option<&'static nsllm::provider::Provider> {
    llm.provider
        .as_deref()
        .and_then(nsllm::provider::find)
        .or_else(|| {
            llm.emitter
                .model
                .as_deref()
                .and_then(|spec| nsllm::provider::split_model(spec).0)
        })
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
        assert!(field_of(Owner::Process, "llm.provider").is_some());
        assert!(field_of(Owner::Company, "whatsapp.phone_number_id").is_some());
        // Not on the page, so not writable through it — including the keys
        // a company must never set for itself.
        assert!(field_of(Owner::Company, "serve.listen").is_none());
        assert!(field_of(Owner::Company, "http.listen").is_none());
        assert!(field_of(Owner::Process, "anything.else").is_none());
    }

    /// The process-owned keys are refused in a company file by the overlay
    /// loader (`tenant::PROCESS_OWNED`), which these pages run until S5. The page must not offer them at all, or it
    /// would present a control whose every save is refused.
    #[test]
    fn no_company_field_is_one_the_loader_would_refuse() {
        for field in fields().filter(|f| f.owner == Owner::Company) {
            let head = field.path.split('.').next().expect("a path has a head");
            assert_ne!(head, "http", "{}", field.path);
            assert_ne!(head, "models", "{}", field.path);
            assert!(
                !field.path.starts_with("serve."),
                "{} is process-owned",
                field.path
            );
            assert_ne!(field.path, "engine.shard_worker_slots", "process-owned");
        }
    }

    /// UI-4. Each new field writes the file its owner allows, as the loader treats it: the
    /// datastore, router, pointer and recall are a company's (none is process-owned), the local
    /// model service is the process's.
    #[test]
    fn the_ui4_fields_have_the_loader_s_owner() {
        for path in [
            "datastore.url",
            "datastore.source.url",
            "datastore.live_stock.key_env",
            "router.enabled",
            "pointer.addr",
            "pointer.token_env",
            "recall.hybrid",
            "recall.encoder",
        ] {
            assert!(field_of(Owner::Company, path).is_some(), "{path}");
            assert!(field_of(Owner::Process, path).is_none(), "{path}");
        }
        for path in ["models.enabled", "models.base_url", "models.timeout_ms"] {
            assert!(field_of(Owner::Process, path).is_some(), "{path}");
            assert!(field_of(Owner::Company, path).is_none(), "{path}");
        }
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

    /// U-D3. What left the page is not writable through it either.
    #[test]
    fn the_fields_the_page_dropped_are_not_writable() {
        for owner in [Owner::Process, Owner::Company] {
            assert!(field_of(owner, "engine.worker_slots").is_none());
            assert!(field_of(owner, "groups").is_none());
        }
        // rest_flow moved to the Flows tab and kept its entry.
        assert!(field_of(Owner::Company, "library.rest_flow").is_some());
    }

    #[test]
    fn a_choice_field_offers_the_values_the_config_accepts() {
        let auth = field_of(Owner::Process, "serve.auth").expect("the field");
        assert_eq!(auth.choices, &["shared", "jwt"]);
    }

    /// With no company, config.toml's WhatsApp account is the one in use, and its keys are named.
    #[test]
    fn the_process_s_own_whatsapp_keys_are_named() {
        let base = AppConfig::parse(
            "[llm]\nprovider = \"ollama\"\n\
             [whatsapp]\nphone_number_id = \"1\"\naccess_token_env = \"WA_TOKEN\"\n\
             app_secret_env = \"WA_SECRET\"\nsession_salt_env = \"WA_SALT\"\n",
        )
        .expect("parses");
        let named = variables_named(&base, &[]);
        for (name, path) in [
            ("WA_TOKEN", "whatsapp.access_token_env"),
            ("WA_SECRET", "whatsapp.app_secret_env"),
            ("WA_SALT", "whatsapp.session_salt_env"),
        ] {
            let found = named
                .iter()
                .find(|r| r.name == name)
                .unwrap_or_else(|| panic!("{name} is named: {named:?}"));
            assert_eq!(found.path, path);
            assert_eq!(found.company, None, "the process's own");
        }
    }

    /// U-D4: the test chat's classifier key, listed though no config names it.
    #[test]
    fn the_test_chat_names_its_classifier_key() {
        let listed = test_chat_variables();
        assert!(listed.iter().any(|r| r.name == "OPENROUTER_API_KEY"
            && r.used_for == "test chat classifier (Jev)"
            && r.company.is_none()));
    }

    #[test]
    fn the_variables_listed_are_the_ones_the_config_names() {
        let base = AppConfig::parse(
            "[llm]\nprovider = \"openrouter\"\napi_key_env = \"MY_KEY\"\n\
             [serve]\nauth = \"shared\"\ntoken_env = \"MY_SOCKET_TOKEN\"\n",
        )
        .expect("parses");
        let acme = AppConfig::parse(
            "[auth]\nsigning_key_envs = [\"ACME_NOW\", \"ACME_BEFORE\"]\n\
             [whatsapp]\nphone_number_id = \"1\"\naccess_token_env = \"ACME_WA_TOKEN\"\n\
             app_secret_env = \"ACME_WA_SECRET\"\nsession_salt_env = \"ACME_WA_SALT\"\n",
        )
        .expect("parses");
        let named = variables_named(&base, &[("acme".to_string(), acme)]);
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
        let previous = named
            .iter()
            .find(|r| r.name == "ACME_BEFORE")
            .expect("previous");
        assert!(previous.used_for.contains("previous"), "{previous:?}");
    }

    /// T1.1. Every entry says where it is named, and whose it is — the two
    /// things that turn a list of variables into something an operator can
    /// act on without opening a file.
    #[test]
    fn every_reference_carries_its_path_and_its_owner() {
        let base = AppConfig::parse("[llm]\nprovider = \"openrouter\"\napi_key_env = \"MY_KEY\"\n")
            .expect("parses");
        let acme = AppConfig::parse("[auth]\nsigning_key_envs = [\"ACME_NOW\"]\n").expect("parses");
        let named = variables_named(&base, &[("acme".to_string(), acme)]);

        let process = named.iter().find(|r| r.name == "MY_KEY").expect("the key");
        assert_eq!(process.path, "llm.api_key_env");
        assert_eq!(process.company, None, "the process's own");

        let theirs = named.iter().find(|r| r.name == "ACME_NOW").expect("theirs");
        assert_eq!(theirs.path, "auth.signing_key_envs");
        assert_eq!(theirs.company.as_deref(), Some("acme"));
    }

    /// A company with no `[llm]` of its own is not a company referencing
    /// the process's key: it would make that key look shared as soon as a
    /// second company existed, and sharing is the one thing this page must
    /// not cry wolf about.
    #[test]
    fn a_company_without_its_own_provider_references_no_key() {
        let base =
            AppConfig::parse("[llm]\nprovider = \"openrouter\"\napi_key_env = \"SHARED_KEY\"\n")
                .expect("parses");
        let plain = AppConfig::parse("[store]\npath = \"ns-acme.sqlite\"\n").expect("parses");
        let named = variables_named(&base, &[("acme".to_string(), plain)]);
        assert!(
            !named.iter().any(|r| r.company.is_some()),
            "a company claimed a key it never named: {named:?}"
        );
    }

    /// A `provider:model` prefix picks a provider, and a provider brings a
    /// key variable with it. Missing it would leave the company's real key
    /// in no row at all — unlistable, never shared, and counted as nothing
    /// missing on a company that cannot make a single request.
    #[test]
    fn a_company_that_picks_its_provider_in_the_model_prefix_still_names_a_key() {
        let base = AppConfig::parse("[llm]\napi_key_env = \"HOUSE_KEY\"\n").expect("parses");
        let acme = AppConfig::parse("[llm.emitter]\nmodel = \"mistral:mistral-small-latest\"\n")
            .expect("parses");
        let named = variables_named(&base, &[("acme".to_string(), acme)]);
        let theirs = named
            .iter()
            .find(|r| r.company.as_deref() == Some("acme"))
            .expect("acme names a key through the prefix");
        assert_eq!(theirs.name, "MISTRAL_API_KEY");
        // And the row points at the control that actually chose it.
        assert_eq!(theirs.path, "llm.emitter.model");
    }

    /// The prefix beats `[llm] api_key_env` in the resolver, so it has to
    /// beat it here too — otherwise the page names a variable whose value
    /// is not the one the call is made with.
    #[test]
    fn a_prefix_outranks_the_shared_key_the_way_the_resolver_does() {
        let base = AppConfig::parse(
            "[llm]\napi_key_env = \"HOUSE_KEY\"\n[llm.emitter]\nmodel = \"mistral:m\"\n",
        )
        .expect("parses");
        let named = variables_named(&base, &[]);
        let emitter = named
            .iter()
            .find(|r| r.used_for.contains("emitter"))
            .expect("the emitter's key");
        assert_eq!(emitter.name, "MISTRAL_API_KEY");
        assert_eq!(emitter.path, "llm.emitter.model");
    }

    /// T2.2's half of the vault: a company that names its own key is a
    /// reference like any other, and the row can say whose it is.
    #[test]
    fn a_company_with_its_own_key_is_a_reference_of_its_own() {
        let base = AppConfig::parse("[llm]\napi_key_env = \"SHARED_KEY\"\n").expect("parses");
        let acme =
            AppConfig::parse("[llm]\nprovider = \"groq\"\napi_key_env = \"ACME_PROVIDER_KEY\"\n")
                .expect("parses");
        let named = variables_named(&base, &[("acme".to_string(), acme)]);
        let theirs = named
            .iter()
            .find(|r| r.name == "ACME_PROVIDER_KEY")
            .expect("the company's own key");
        assert_eq!(theirs.company.as_deref(), Some("acme"));
        assert_eq!(theirs.path, "llm.api_key_env");
    }

    /// A local server needs no key, so naming one on the page would be a
    /// box nobody has to fill in and everybody would try to.
    #[test]
    fn a_local_provider_names_no_key() {
        let base = AppConfig::parse("[llm]\nprovider = \"ollama\"\n").expect("parses");
        let named = variables_named(&base, &[]);
        let names: Vec<&str> = named.iter().map(|r| r.name.as_str()).collect();
        assert!(
            !names.iter().any(|n| n.contains("API_KEY")),
            "a local provider asked for a key: {names:?}"
        );
    }
}
