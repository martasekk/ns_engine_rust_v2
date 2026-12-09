//! `ns-app admin`: a page for setting this deployment up.
//!
//! What it is for is the hour before anything works — choosing a provider,
//! naming the variable its key lives in, putting the key there, adding a
//! bot, giving that bot a signing key — done in a form instead of in
//! four files and a shell. It is a *setup* tool, not an operations console:
//! it shows no logs and no spend. It does show, read-only, the conversations
//! and customers the bots' store holds (page plan 3j, [`StoreViews`]): who
//! wrote, to which bot, and what was said, behind the same token.
//!
//! # Two rules it does not bend
//!
//! **A secret never goes into the config.** The config names variables, and
//! that is what keeps a key out of a file somebody commits. The page writes
//! *values* to a `.env` beside it ([`secrets`]) and leaves the naming where
//! it was.
//!
//! **A secret never goes to the browser.** The page is told a variable's
//! name, what the config uses it for, and whether it is set. Never the
//! value. A settings page that renders keys puts them in the scrollback and
//! the cache of everyone who opens it, and there is no reason it ever needs
//! to read one back.
//!
//! # Who may reach it
//!
//! Loopback only, with no flag to say otherwise — unlike the channels, which
//! have `allow_remote` for an operator who meant it. This one edits
//! credentials and has no TLS, so "meant it" is not a thing it accepts.
//! Beyond that it is one token, presented as a bearer credential on every API
//! call, because "on loopback" is not an authorisation argument on a machine
//! with more than one user or a browser that runs other people's javascript.
//! A bearer header, never a cookie: a cross-site page cannot make the browser
//! send it, so there is no request forgery to defend against, and a token in a
//! cookie is refused like none.
//!
//! The token is kept in `.env` as `NS_ADMIN_TOKEN` (one-process plan C3,
//! [`token`]): minted from the operating system's random source the first time
//! it is needed, the same for `ns-app serve`'s page and `ns-app admin`, and
//! printed again by `ns-app admin-link`. Removing it and restarting rotates it.
//!
//! # Map
//!
//! | module       | what it owns                                        |
//! |--------------|-----------------------------------------------------|
//! | [`document`] | changing one key in a TOML file, comments and all   |
//! | [`schema`]   | which keys the page may set, and what each means    |
//! | [`secrets`]  | the values the config only names                    |
//! | `control`    | what a save does to the bots behind the page ([`ControlHooks`]) |
//! | `views`      | conversations and customers, read from the store    |
//! | this file    | the socket, the routes, and who may call them       |
//!
//! Moved out of `ns-app` into this crate (one-process plan, C1). What only the binary can do
//! is handed in: the test chat's engines ([`TryChatEngines`]) and whether a variable is in the
//! process environment (`is_set`), since this crate does not read the environment.

mod control;
mod flows;
mod library;
// The schema and the TOML editing moved to ns-settings (one-process plan, A3); the paths here stay.
pub(crate) use nssettings::{document, schema};
pub mod secrets;
pub mod token;
mod try_chat;
mod views;
// The config model, the bot set and the flow library, under the paths this code had in `ns-app`.
pub use control::{
    Applied, BotApplied, BotState, ControlHooks, LiveState, Saved, SecretsMode, Standalone,
    StoreViews,
};
use nssettings::save::{a_usable_name, pasted_key_name, to_bot_setting, to_setting};
use nssettings::{bots, config, flowlib, DEFAULT_BOT};
pub use token::{admin_link, admin_token, TokenError, ADMIN_TOKEN_VAR};
pub use try_chat::{Model, TryChat, TryChatEngines, TryEngine, TryError};

use std::io::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nschannel_http::http::{read_request, Request, Response};
use tokio::io::BufReader;
use tokio::net::{TcpListener, TcpStream};

use crate::config::AppConfig;
use document::Setting;

/// The page itself, compiled in: a setup tool that cannot find its own
/// assets is worse than one file that is bigger than it looks. One shell
/// (docs/plans/archive/2026-12-03-one-app-ui.md): a bar with the tabs, the flow
/// editor (docs/flows-spec.md) as the Flows tab and the settings as the rest.
const SHELL: &str = include_str!("ui/index.html");
/// The settings tabs' script, kept apart so its tests can read it.
const SETTINGS_JS: &str = include_str!("ui/settings.js");
/// What the shell loads from `/ui/<name>`: these names exactly, nothing
/// else under `/ui/`. (name, content type, body).
const ASSETS: [(&str, &str, &str); 6] = [
    (
        "app.css",
        "text/css; charset=utf-8",
        include_str!("ui/app.css"),
    ),
    ("settings.js", "text/javascript; charset=utf-8", SETTINGS_JS),
    (
        "flows.js",
        "text/javascript; charset=utf-8",
        include_str!("ui/flows.js"),
    ),
    // The places and their addresses (page plan P5): pure functions the shell imports, and
    // crates/admin/ui-tests/ runs under `node --test`.
    (
        "view.mjs",
        "text/javascript; charset=utf-8",
        include_str!("ui/view.mjs"),
    ),
    // The conversations' list and transcript (page plan P7), a module importing view.mjs.
    (
        "conversations.js",
        "text/javascript; charset=utf-8",
        CONVERSATIONS_JS,
    ),
    // The customers' list and one customer (page plan P8), a module importing view.mjs.
    (
        "customers.js",
        "text/javascript; charset=utf-8",
        CUSTOMERS_JS,
    ),
];
/// The conversations' script (page plan P7), kept apart so its test can read it.
const CONVERSATIONS_JS: &str = include_str!("ui/conversations.js");
/// The customers' script (page plan P8), kept apart so its test can read it.
const CUSTOMERS_JS: &str = include_str!("ui/customers.js");

/// The most a save may be. A persona is prose; nothing here is a file
/// upload.
const MAX_BODY: usize = 256 * 1024;

pub(crate) struct Admin {
    /// The directory holding `config.toml`, the library and `bots/`.
    /// Everything this page reads or writes is under it.
    root: PathBuf,
    token: String,
    /// The Flows page's test chats, kept in memory only and gone when the process ends.
    chats: try_chat::Chats,
    /// Held from a file's read to its write by every save, so two saves at once cannot each
    /// read the old file and have the second write drop the first's change (S5g). Taken only on
    /// tokio's blocking pool, never across an `.await` (C1b, S8). Shared with [`bind`], which
    /// holds it while it mints the page's token into `.env` (C3).
    saving: Arc<std::sync::Mutex<()>>,
    /// Whether a variable is in the process environment, whatever its value: the binary's
    /// answer, since this crate does not read the environment (one-process plan, C1).
    is_set: IsSet,
    /// What the process behind the page does with a save, and what it runs now (C2b).
    hooks: Arc<dyn ControlHooks>,
}

/// The binary's presence check on the process environment.
type IsSet = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// The settings page's socket, bound and not yet served (one-process plan C2a). Binding is apart
/// from serving so that `ns-app serve` can take the page's port before anything else can fail,
/// and decide only later whether the page serves beside the bots or alone.
pub struct Bound {
    listener: TcpListener,
    addr: SocketAddr,
    token: String,
    /// The save lock the page's saves will take, taken already for the token's first write.
    saving: Arc<std::sync::Mutex<()>>,
}

/// Binds the page's socket on `listen`, which must be a loopback `host:port`, and then takes
/// the page's token for the folder `root` ([`admin_token`]: `exported`, else `root/.env`'s,
/// else a new one minted into `.env` under the page's save lock). Nothing is printed and nothing
/// is served until [`Bound::serve`].
///
/// The error's text is what `ns-app admin` prints before it exits 1: a `listen` that is not a
/// `host:port` (`InvalidInput`), one off loopback (`PermissionDenied`), the bind's own error
/// with the address in front, or a token that could not be had (`Other`, carrying the
/// [`TokenError`]: never a weaker token instead).
pub async fn bind(
    listen: &str,
    root: &Path,
    exported: Option<String>,
) -> Result<Bound, std::io::Error> {
    use std::io::{Error, ErrorKind};
    let addr: SocketAddr = listen.parse().map_err(|_| {
        Error::new(
            ErrorKind::InvalidInput,
            format!("{listen:?} is not a host:port"),
        )
    })?;
    // No `allow_remote` here, deliberately: this page edits credentials and
    // has no TLS. An operator who wants it from another machine has an SSH
    // tunnel, which is the tool for that and is already on their box.
    if !addr.ip().is_loopback() {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            format!(
                "refusing to serve the settings page on {addr}: it edits credentials and has \
                 no TLS, so it is loopback only — forward a port instead"
            ),
        ));
    }
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| Error::new(e.kind(), format!("{addr}: {e}")))?;
    let addr = listener.local_addr()?;
    // After the bind, so only the process that holds the page's port mints a token.
    let saving: Arc<std::sync::Mutex<()>> = Arc::default();
    let (lock, root) = (Arc::clone(&saving), root.to_path_buf());
    let token = tokio::task::spawn_blocking(move || {
        let _saving = lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        admin_token(&root, exported.as_deref())
    })
    .await
    .map_err(Error::other)?
    .map_err(Error::other)?;
    Ok(Bound {
        listener,
        addr,
        token,
        saving,
    })
}

impl Bound {
    /// The address the page answers on: the one asked for, with the port the system chose for
    /// port 0.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// The page's token, as the printed link carries it: for a caller that calls the page itself
    /// (serve's tests).
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Serves until the process is stopped. Prints the one URL that works first.
    ///
    /// `engines` builds the test chat's engines; `is_set` says whether a variable counts as
    /// exported, in force whatever the file says (blank or not unicode still counts); `hooks` is
    /// what the process behind the page does with a save ([`Standalone`] for `ns-app admin`).
    /// Returns only when the listener stops accepting.
    pub async fn serve(
        self,
        root: PathBuf,
        engines: Arc<dyn TryChatEngines>,
        is_set: Arc<dyn Fn(&str) -> bool + Send + Sync>,
        hooks: Arc<dyn ControlHooks>,
    ) -> Result<(), std::io::Error> {
        let Bound {
            listener,
            addr,
            token,
            saving,
        } = self;
        // The token is in the fragment, which is never sent with a request and
        // so reaches no request log; the page reads it there and presents it as a
        // bearer credential on each call. It is printed only to a terminal (C4, 3e).
        use std::io::IsTerminal as _;
        for line in start_lines(addr, &token, std::io::stdout().is_terminal()) {
            println!("{line}");
        }

        let admin = Arc::new(Admin {
            root,
            token,
            saving,
            chats: try_chat::Chats::new(engines),
            is_set,
            hooks,
        });
        loop {
            let Ok((stream, peer)) = listener.accept().await else {
                return Err(std::io::Error::other(
                    "the settings listener stopped accepting",
                ));
            };
            let admin = admin.clone();
            tokio::spawn(async move {
                connection(&admin, stream, peer).await;
            });
        }
    }
}

/// What the page prints when it starts (one-process plan C4; 3e: the token is never printed into
/// a log). To a terminal: the link with its token, for the operator to open. Anywhere else (a
/// service, output piped into a log file): the address alone, and where to get the link.
fn start_lines(addr: SocketAddr, token: &str, terminal: bool) -> [String; 2] {
    if terminal {
        [
            format!("Settings: {}", admin_link(addr, token)),
            "(loopback only; the same link works after a restart, and `ns-app admin-link` prints \
             it again)"
                .to_string(),
        ]
    } else {
        [
            format!("Settings: http://{addr}/"),
            "(loopback only; the link with its token is printed only to a terminal: \
             `ns-app admin-link` prints it)"
                .to_string(),
        ]
    }
}

async fn connection(admin: &Arc<Admin>, stream: TcpStream, peer: SocketAddr) {
    let (r, mut w) = stream.into_split();
    let mut reader = BufReader::new(r);
    loop {
        let request = match read_request(&mut reader, MAX_BODY).await {
            Ok(Some(request)) => request,
            Ok(None) => return,
            Err(e) => {
                let _ = Response::refused(e.status()).write_to(&mut w, false).await;
                return;
            }
        };
        let keep_alive = request.keep_alive;
        let response = route(admin, &request).await;
        if response.write_to(&mut w, keep_alive).await.is_err() || !keep_alive {
            return;
        }
        let _ = peer;
    }
}

async fn route(admin: &Arc<Admin>, request: &Request) -> Response {
    // The page carries no data, so it is served before anything is checked;
    // everything it then asks for is not.
    // `/flows` is the same shell, opening on the Flows tab; no redirect, so
    // its `?bot=` stays in the address for the editor to read.
    if request.method == "GET" && matches!(request.path(), "/" | "/index.html" | "/flows") {
        return Response {
            status: 200,
            content_type: "text/html; charset=utf-8",
            headers: Vec::new(),
            body: SHELL.as_bytes().to_vec(),
        }
        .with_header("cache-control", "no-store");
    }
    // The shell's scripts and sheets carry no data either. An unknown name is
    // a 404 with or without the token, so nothing under /ui/ is a guess at it.
    if let Some(name) = request.path().strip_prefix("/ui/") {
        return match ASSETS.iter().find(|(asset, _, _)| *asset == name) {
            Some((_, content_type, body)) if request.method == "GET" => Response {
                status: 200,
                content_type,
                headers: Vec::new(),
                body: body.as_bytes().to_vec(),
            }
            .with_header("cache-control", "no-store"),
            _ => Response::refused(404),
        };
    }
    // Page plan 3j: no API answer is kept by the browser; some carry what customers said.
    let response = api(admin, request).await;
    if request.path().starts_with("/api/") {
        response.with_header("cache-control", "no-store")
    } else {
        response
    }
}

/// Everything past the page's own files: the token, then the routes.
async fn api(admin: &Arc<Admin>, request: &Request) -> Response {
    if !authorised(admin, request) {
        return Response::refused(401);
    }
    // C2b: what runs behind the page now, read from what the process holds.
    if request.method == "GET" && request.path() == "/api/live" {
        return Response::json(200, &admin.hooks.live().json());
    }
    // Page plan 3j: the read-only views of conversations and customers, read from the store.
    if let Some(response) = views::route(admin, request).await {
        return response;
    }
    // The test chat is async and answers only `POST /api/try/...`, which no route below takes, so
    // asking it first changes no answer.
    if let Some(response) = try_chat::route(admin, request).await {
        return response;
    }
    // C1b (S8): everything below reads and writes files with `std::fs`, and the saves take the
    // save lock, so it runs on tokio's blocking pool. The lock is taken inside this closure and
    // released when it returns: no guard is ever held across an `.await`.
    let saved = saved_by(request);
    let (blocking, request) = (Arc::clone(admin), copy_of(request));
    let mut response = tokio::task::spawn_blocking(move || {
        flows::route(&blocking, &request).unwrap_or_else(|| blocking.answer(&request))
    })
    .await
    .unwrap_or_else(|e| unfinished(&e));
    // C2b (3d, S8): a save that landed is applied now, after the closure above has let go of the
    // save lock, and its answer says what came of it under `"applied"`, a field no earlier page
    // read. Two saves can reach this in either order: each applies the files as they are now.
    if let (Some(saved), 200) = (saved, response.status) {
        let applied = admin.hooks.after_save(saved).await;
        if let Ok(serde_json::Value::Object(mut body)) =
            serde_json::from_slice::<serde_json::Value>(&response.body)
        {
            body.insert("applied".to_string(), applied.json());
            if let Ok(bytes) = serde_json::to_vec(&body) {
                response.body = bytes;
            }
        }
    }
    response
}

/// Which save `request` is, when it is one: every route that writes a file the bots are built
/// from, or `.env`.
fn saved_by(request: &Request) -> Option<Saved> {
    let path = request.path();
    match (request.method.as_str(), path) {
        // A pasted key writes `.env` and the bot's entry: a settings save of that entry.
        ("POST", "/api/settings" | "/api/bot/key") => Some(Saved::Settings),
        ("POST", "/api/bot" | "/api/bot/remove") => Some(Saved::Bot),
        ("POST", "/api/library") => Some(Saved::Library),
        ("POST", "/api/secret" | "/api/secret/remove") => Some(Saved::Secret),
        ("POST" | "DELETE", _) if path.starts_with("/api/flows/") => Some(Saved::Flow),
        _ => None,
    }
}

/// The request as an owned value, for a closure that must own what it reads. `Request` is not
/// `Clone`; its fields are public.
fn copy_of(request: &Request) -> Request {
    Request {
        method: request.method.clone(),
        target: request.target.clone(),
        headers: request.headers.clone(),
        body: request.body.clone(),
        keep_alive: request.keep_alive,
    }
}

/// The answer when the blocking work of a request panicked or was cancelled: the page's internal
/// error, a 500 with the reason, as the Flows endpoints answer a store failure.
fn unfinished(e: &tokio::task::JoinError) -> Response {
    Response::json(
        500,
        &serde_json::json!({ "error": format!("the request did not finish: {e}") }),
    )
}

impl Admin {
    /// The settings, library, bot and secret routes: synchronous, run on the blocking pool by
    /// [`route`].
    fn answer(&self, request: &Request) -> Response {
        match (request.method.as_str(), request.path()) {
            ("GET", "/api/state") => self.state(),
            ("GET", "/api/vault") => self.vault(),
            ("GET", "/api/library") => self.library(),
            ("POST", "/api/library") => self.save_library(&request.body),
            ("POST", "/api/settings") => self.save_settings(&request.body),
            ("POST", "/api/bot") => self.add_bot(&request.body),
            ("POST", "/api/bot/remove") => self.remove_bot(&request.body),
            ("POST", "/api/bot/rename") => refuse_rename(),
            ("POST", "/api/bot/key") => self.paste_key(&request.body),
            ("POST", "/api/secret") => self.save_secret(&request.body),
            ("POST", "/api/secret/remove") => self.remove_secret(&request.body),
            _ => Response::refused(404),
        }
    }
}

/// Where the flows a request is about live (S5d). `?bot=<id>` names a `[[bots]]` entry of
/// `config.toml`, whose own flows are in `bots/<id>/flows/`; without it, the shared library
/// `flows/` that `[library] flow` names from. A bot no entry lists is refused, so a typo cannot
/// start a folder nobody runs, and `?company=` from a page loaded before S5 is refused rather than
/// read as the shared library.
fn flow_root(admin: &Admin, request: &Request) -> Result<PathBuf, Response> {
    if request.query("company").is_some() {
        return Err(bad_request(
            "?company= is no longer read: flows belong to a bot (?bot=<id>) or to the shared \
             library (neither). Reload the page."
                .to_string(),
        ));
    }
    let Some(id) = request.query("bot") else {
        return Ok(admin.root.clone());
    };
    if !crate::bots::valid_library_name(&id) {
        return Err(bad_request(format!(
            "{id:?} is not a usable bot id: letters, digits, - and _ only"
        )));
    }
    // A folder with no config.toml lists no bots, as `ns-app` itself reads it.
    let text = std::fs::read_to_string(admin.root.join("config.toml")).unwrap_or_default();
    let config = AppConfig::parse(&text).map_err(|e| bad_request(format!("config.toml: {e}")))?;
    if !config.bots.iter().any(|b| b.id == id) {
        return Err(Response::json(
            404,
            &serde_json::json!({
                "error": format!("no bot {id}: config.toml has no [[bots]] entry with that id")
            }),
        ));
    }
    Ok(crate::bots::bot_flow_root(&admin.root, &id))
}

/// Constant-time, because a comparison that stops at the first wrong byte
/// tells a local script how much of the token it has guessed. Only the bearer
/// header is read: a token in a cookie, or anywhere else, is no token (3e).
fn authorised(admin: &Arc<Admin>, request: &Request) -> bool {
    let Some(value) = request.header("authorization") else {
        return false;
    };
    let Some(presented) = value.strip_prefix("Bearer ").map(str::trim) else {
        return false;
    };
    let (a, b) = (presented.as_bytes(), admin.token.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A save into config.toml. `deny_unknown_fields` (S5h): a page loaded before S5 sends
/// `{company, values}`, and that is refused rather than written into config.toml.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct SaveRequest {
    /// S5l: the `[[bots]]` entry this is for; absent, config.toml's own tables.
    #[serde(default)]
    bot: Option<String>,
    values: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BotRequest {
    id: String,
}

/// A key pasted into one bot's key field (page plan 3e): `path` is `llm.api_key_env` or
/// `telegram_token_env`, `value` the key itself, which goes into `.env` and never back.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct BotKeyRequest {
    bot: String,
    path: String,
    value: String,
}

#[derive(serde::Deserialize)]
struct LibraryRequest {
    /// "persona" or "module".
    kind: String,
    name: String,
    #[serde(default)]
    text: String,
    /// This is a new thing, not an edit. A name already taken is refused
    /// rather than blanked.
    #[serde(default)]
    fresh: bool,
}

/// Everything read off disk for one request. Built once per call so the
/// form and the vault are always describing the same files.
struct Survey {
    /// config.toml as parsed, which is a reader of the library too.
    base: AppConfig,
    process_values: serde_json::Value,
    named: Vec<secrets::Reference>,
    /// S5n: one row per `[[bots]]` entry, in order.
    bots: Vec<serde_json::Value>,
    /// S5n: what `ns-app serve` would refuse about the bots as a set, said before it does.
    bots_warning: Option<String>,
    /// Page plan 3e: the ids of the listed bots, in order.
    bot_ids: Vec<String>,
    /// Page plan 3e: per Shared path a bot may set for itself, the bots whose entry sets it.
    overrides: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct SecretRequest {
    name: String,
    #[serde(default)]
    value: String,
}

impl Admin {
    fn config_path(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    /// Everything the page draws itself from, in one call: the two field
    /// schemas, the current value of each, the bots, and which
    /// variables are set.
    fn state(&self) -> Response {
        let survey = match self.survey() {
            Ok(survey) => survey,
            Err(e) => return Response::json(200, &serde_json::json!({ "error": e })),
        };
        Response::json(
            200,
            &serde_json::json!({
                "root": self.root.display().to_string(),
                // Every field by tab, each with its owner; the values of
                // config.toml's, every path of it.
                "sections": schema::SECTIONS,
                "process": { "values": survey.process_values },
                // How a client proves who it is: the page shows the shared
                // token or the signing keys by it.
                "auth": match survey.base.serve.auth {
                    crate::config::AuthMode::Shared => "shared",
                    crate::config::AuthMode::Jwt => "jwt",
                },
                // S5d, S5n: the bots config.toml lists, one row each, for the picker and the
                // bot list.
                "bots": survey.bots,
                "botsWarning": survey.bots_warning,
                // Page plan 3e: per Shared path, the bots that set their own value.
                "overrides": survey.overrides,
                "secrets": secrets::status(&self.root, &survey.named, &*self.is_set),
                "secretsFile": secrets::SECRETS_FILE,
            }),
        )
    }

    /// The vault: every variable the configuration names, and every one the
    /// file holds that nothing names yet. Values are not part of it — the
    /// route exists to say what is set and who reaches for it.
    fn vault(&self) -> Response {
        let survey = match self.survey() {
            Ok(survey) => survey,
            Err(e) => return Response::json(200, &serde_json::json!({ "error": e })),
        };
        // The config's variables, and the one the test chat reads though no config names it (U-D4).
        let mut wanted = survey.named;
        wanted.extend(schema::test_chat_variables());
        // Page plan 3e: each entry also says which bots name it and whether Shared does.
        let entries: Vec<serde_json::Value> = secrets::vault(&self.root, &wanted, &*self.is_set)
            .into_iter()
            .map(|entry| {
                let owners = Owners::of(&entry.referenced_by, &survey.bot_ids);
                let mut json = serde_json::json!(entry);
                json["bots"] = serde_json::json!(owners.bots);
                json["shared"] = serde_json::json!(owners.shared);
                json
            })
            .collect();
        Response::json(
            200,
            &serde_json::json!({
                "entries": entries,
                "secretsFile": secrets::SECRETS_FILE,
            }),
        )
    }

    /// The shared library: every persona and module, each carrying the
    /// bots that name it. The readers travel with the thing because
    /// the page has to name them before an edit, not after.
    fn library(&self) -> Response {
        let survey = match self.survey() {
            Ok(survey) => survey,
            Err(e) => return Response::json(200, &serde_json::json!({ "error": e })),
        };
        Response::json(
            200,
            &serde_json::json!({
                "entries": library::list(&self.root, &survey.base),
            }),
        )
    }

    fn save_library(&self, body: &[u8]) -> Response {
        let _saving = self.save_lock();
        let Ok(request) = serde_json::from_slice::<LibraryRequest>(body) else {
            return Response::refused(400);
        };
        let Some(kind) = library::Kind::parse(&request.kind) else {
            return bad_request(format!(
                "{:?} is not something this library holds — a persona or a module",
                request.kind
            ));
        };
        match library::write(
            &self.root,
            kind,
            request.name.trim(),
            &request.text,
            request.fresh,
        ) {
            Ok(()) => Response::json(
                200,
                &serde_json::json!({ "saved": request.name, "kind": request.kind }),
            ),
            Err(e) => bad_request(e),
        }
    }

    /// config.toml and every variable it names: what both `/api/state` and `/api/vault` are built
    /// from, read once so the two can never disagree.
    fn survey(&self) -> Result<Survey, String> {
        // config.toml as startup reads it, so the page reports what is in force rather than what
        // the file says in isolation.
        let base_text = std::fs::read_to_string(self.config_path()).unwrap_or_default();
        let mut base = AppConfig::parse(&base_text).map_err(|e| e.to_string())?;
        base.datastore = resolved_datastore(&base_text, crate::DEFAULT_BOT);
        let doc = document::read(&self.config_path()).map_err(|e| e.to_string())?;
        let named = schema::variables_named(&base, &base_text);
        let (bots, bots_warning) = self.bot_rows(&base_text, &base, &doc);
        Ok(Survey {
            process_values: values_of(&doc),
            bot_ids: base.bots.iter().map(|b| b.id.clone()).collect(),
            overrides: overrides_of(&doc, &base),
            base,
            named,
            bots,
            bots_warning,
        })
    }

    /// One row per `[[bots]]` entry (S5n): its id and name, every key as written (null for one
    /// left out, so posting a row back changes nothing), the model its emitter resolves to, how
    /// a message reaches it, and what the loader says about it, judged as startup judges the set.
    fn bot_rows(
        &self,
        base_text: &str,
        base: &AppConfig,
        doc: &toml_edit::DocumentMut,
    ) -> (Vec<serde_json::Value>, Option<String>) {
        let loaded = crate::bots::load_bots(base_text, &self.root);
        // Page plan 3e: a key field's variable, with whether it is set (in `.env` or exported).
        let in_file = secrets::read(&self.root.join(secrets::SECRETS_FILE));
        let variable = |name: Option<String>| match name {
            Some(name) => serde_json::json!({
                "set": in_file.contains_key(&name) || (self.is_set)(&name),
                "name": name,
            }),
            None => serde_json::Value::Null,
        };
        // Shared's provider key: the variable Shared's emitter resolves to; none on a local server.
        let shared_key = base
            .llm
            .role(crate::config::Role::Emitter)
            .ok()
            .filter(|target| !target.local)
            .map(|target| target.api_key_env);
        // Fix review 3a: each row's resolved key is built from its own entry, as the test chat
        // builds it (`try_chat::model_config`), so a bot the loader refuses takes no other's.
        let shared_table: Option<toml::Table> = toml::from_str(base_text).ok();
        let rows = base
            .bots
            .iter()
            .map(|entry| {
                let id = entry.id.as_str();
                let mut values = serde_json::Map::new();
                for field in schema::fields().filter(|f| f.owner == schema::Owner::Bot) {
                    values.insert(
                        field.path.to_string(),
                        setting_json(document::bot_get(doc, id, field.path)),
                    );
                }
                let (model, problem) = match &loaded {
                    Ok(set) => match set.iter().find(|b| b.id == id) {
                        Some(bot) => match bot
                            .app
                            .llm
                            .role(crate::config::Role::Emitter)
                            .and_then(|t| bot.app.resolves().map(|()| t))
                        {
                            Ok(target) => (Some(target.model), None),
                            Err(e) => (None, Some(e)),
                        },
                        None => (None, None),
                    },
                    // The loader stops at the first refusal and names the bot; a refusal that
                    // names none (config.toml itself) is every row's.
                    Err(e) => {
                        let said = e.to_string();
                        let names_one = base
                            .bots
                            .iter()
                            .any(|b| said.contains(&format!("{:?}", b.id)));
                        let ours = said.contains(&format!("{id:?}")) || !names_one;
                        (None, ours.then_some(said))
                    }
                };
                let mut reach = Vec::new();
                if entry.web {
                    reach.push("web and socket tokens".to_string());
                }
                for number in entry.whatsapp_numbers.iter().map(|n| n.trim()) {
                    if !number.is_empty() {
                        reach.push(format!("WhatsApp {number}"));
                    }
                }
                let mut row = serde_json::json!({
                    "id": id,
                    "values": values,
                    "model": model,
                    "reach": reach,
                    "problem": problem,
                    // S5o: never a refusal, a warning beside the row.
                    "flows_without_default": flows_without_default(&self.root, base, id),
                    "flow_warning": flow_warning(&self.root, base, id),
                });
                // Page plan 3e, 3f: the bot's own value of every Shared field it may set for
                // itself, null where it takes Shared's (apart from `values`, so posting a row's
                // values back still changes nothing), and its key fields, each with Shared's.
                let own: serde_json::Map<String, serde_json::Value> = schema::fields()
                    .filter(|f| f.per_bot == schema::PerBot::Override)
                    .map(|f| {
                        let value = setting_json(document::bot_get_path(doc, id, f.path));
                        (f.path.to_string(), value)
                    })
                    .collect();
                row["own"] = serde_json::Value::Object(own);
                // Review S2: the provider key the bot's own config resolves to, which is
                // Shared's only when the bot is on Shared's provider. Fix review 3b: a local
                // server is said as `{"local": true}`, needing no key, not left out.
                let resolved_key = shared_table
                    .as_ref()
                    .and_then(|table| crate::bots::bot_app(table, entry).ok())
                    .and_then(|app| app.llm.role(crate::config::Role::Emitter).ok())
                    .map(|target| {
                        if target.local {
                            serde_json::json!({ "local": true })
                        } else {
                            variable(Some(target.api_key_env))
                        }
                    })
                    .unwrap_or(serde_json::Value::Null);
                let keys: serde_json::Map<String, serde_json::Value> = KEY_FIELDS
                    .iter()
                    .map(|path| {
                        let written = match document::bot_get_path(doc, id, path) {
                            Some(Setting::Text(name)) if !name.trim().is_empty() => {
                                Some(name.trim().to_string())
                            }
                            _ => None,
                        };
                        // Telegram has no Shared token beside `[[bots]]`.
                        let shared = match *path {
                            "llm.api_key_env" => shared_key.clone(),
                            _ => None,
                        };
                        let names_own = written.is_some();
                        let mut key = serde_json::json!({
                            "own": variable(written),
                            "shared": variable(shared),
                        });
                        // What a bot naming no key of its own is on (review S2).
                        if *path == "llm.api_key_env" && !names_own {
                            key["resolved"] = resolved_key.clone();
                        }
                        (path.to_string(), key)
                    })
                    .collect();
                row["keys"] = serde_json::Value::Object(keys);
                // The display name (S5l), only when the entry has one.
                if let Some(name) = entry.name.as_deref().filter(|n| !n.trim().is_empty()) {
                    row["name"] = serde_json::json!(name);
                }
                row
            })
            .collect();
        // `ns-app serve` refuses two web bots under `shared` (`factory.rs`): one token for
        // everyone cannot tell them apart. Said here, not refused, so a switch to jwt can follow.
        let web: Vec<&str> = base
            .bots
            .iter()
            .filter(|b| b.web)
            .map(|b| b.id.as_str())
            .collect();
        let warning = (base.serve.auth == crate::config::AuthMode::Shared && web.len() > 1).then(|| {
            format!(
                "ns-app serve will refuse to start: {} web bots ({}) under serve.auth = \"shared\", \
                 whose one token cannot tell them apart. Switch serve.auth to \"jwt\", or turn \
                 web off on all but one bot.",
                web.len(),
                web.join(", ")
            )
        });
        (rows, warning)
    }

    /// Whether the process would start on `doc` once it is written: it has to parse, and then
    /// every bot in it resolve the way startup builds it — an unknown provider parses fine and
    /// stops the process anyway. What the environment decides (keys, tokens) is not judged here:
    /// the vault is where those are set, often after this save.
    fn would_start(&self, doc: &toml_edit::DocumentMut) -> Result<(), String> {
        document::loads_as_config(doc).map_err(|e| e.to_string())?;
        let bots =
            crate::bots::load_bots(&doc.to_string(), &self.root).map_err(|e| e.to_string())?;
        bots.iter().try_for_each(|bot| bot.app.resolves())
    }

    /// The save lock (S5g), held by every save from its read to its write. Each write is a rename,
    /// so a save that panicked while holding it left no half-written file: a poisoned lock is
    /// taken as it is. Called only from synchronous code that [`route`] runs on the blocking pool
    /// (C1b, S8), so the guard can never be held across an `.await`.
    fn save_lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.saving
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn save_settings(&self, body: &[u8]) -> Response {
        let _saving = self.save_lock();
        let Ok(save) = serde_json::from_slice::<SaveRequest>(body) else {
            return Response::refused(400);
        };
        let path = self.config_path();
        let mut doc = match document::read(&path) {
            Ok(doc) => doc,
            Err(e) => return bad_request(e.to_string()),
        };
        let mut writes: Vec<(&str, &'static schema::Field, Setting)> = Vec::new();
        for (field_path, value) in &save.values {
            // The schema is the allowlist, not a hint: a path nobody drew a
            // control for is a caller writing keys of its own choosing.
            // config.toml's own tables, or with `bot` one `[[bots]]` entry (S5l): a bot path such
            // as `model` never lands as a top-level key. In an entry, a Shared field a bot may set
            // for itself (`PerBot::Override`, page plan 3f) is written at its own path as a dotted
            // key; any other Shared field is the process's and is refused there.
            let field = match &save.bot {
                Some(id) => match schema::field_of(schema::Owner::Bot, field_path) {
                    Some(field) => field,
                    None => match schema::field_of(schema::Owner::Config, field_path) {
                        Some(field) if field.per_bot == schema::PerBot::Override => field,
                        Some(_) => {
                            return bad_request(format!(
                                "{field_path} is the process's, one for every bot: set it under \
                                 Shared, not for {id}"
                            ))
                        }
                        None => {
                            return bad_request(format!(
                                "{field_path} is not a key of a bot's entry ({id})"
                            ))
                        }
                    },
                },
                None => match schema::field_of(schema::Owner::Config, field_path) {
                    Some(field) => field,
                    None => {
                        return bad_request(format!(
                            "{field_path} is not a setting this page owns in config.toml"
                        ))
                    }
                },
            };
            let setting = match field.owner {
                schema::Owner::Bot => to_bot_setting(field, value),
                schema::Owner::Config => to_setting(field, value),
            };
            let setting = match setting {
                Ok(setting) => setting,
                Err(e) => return bad_request(e),
            };
            if let Err(e) = a_usable_name(field, &setting) {
                return bad_request(e);
            }
            if let Some(refused) = refuse_the_page_token_as_a_key(field, &setting) {
                return refused;
            }
            // A library field's *value* is a file name, which makes it the
            // one place on this page where an accepted key can still carry
            // a path. The loader refuses it too — this is so the operator
            // hears about it now rather than at the next start.
            if let Err(e) = library_names_are_usable(field, &setting) {
                return bad_request(e);
            }
            writes.push((field_path.as_str(), field, setting));
        }
        // Removals first (a stable sort), so a save that resets a bot's account and sets one of
        // its keys again keeps the key it set, whatever order the page sent them in.
        writes.sort_by_key(|(_, _, setting)| *setting != Setting::Unset);
        // Page plan 3f: the account keys a reset took out of the bot's entry.
        let mut reset: Vec<&str> = Vec::new();
        for (field_path, field, setting) in writes {
            let set = match (&save.bot, field.owner) {
                (Some(id), schema::Owner::Bot) => {
                    document::set_bot(&mut doc, id, field_path, setting)
                }
                // Resetting one account key resets the bot's whole account: a bot left with half
                // an account would run Shared's provider on its own endpoint, or the reverse.
                (Some(id), schema::Owner::Config)
                    if setting == Setting::Unset && ACCOUNT_PATHS.contains(&field_path) =>
                {
                    ACCOUNT_PATHS.iter().try_for_each(|account| {
                        if document::bot_get_path(&doc, id, account).is_none() {
                            return Ok(());
                        }
                        reset.push(*account);
                        document::set_bot_path(&mut doc, id, account, Setting::Unset)
                    })
                }
                (Some(id), schema::Owner::Config) => {
                    document::set_bot_path(&mut doc, id, field_path, setting)
                }
                (None, _) => document::set(&mut doc, field_path, setting),
            };
            if let Err(e) = set {
                return bad_request(e.to_string());
            }
        }
        // The gate: what is written must load, or the next start would fail
        // on a file this page wrote.
        if let Err(e) = self.would_start(&doc) {
            return bad_request(e);
        }
        if let Err(e) = document::write(&path, &doc) {
            return bad_request(e.to_string());
        }
        let mut answer = serde_json::json!({ "saved": path.display().to_string() });
        if save.bot.is_some() {
            answer["reset"] = serde_json::json!(reset);
        }
        Response::json(200, &answer)
    }

    /// S5l: a new `[[bots]]` entry, holding its id alone. The first one turns the process from
    /// the one bot `local` into a listed set: it takes `[whatsapp] phone_number_id` in the same
    /// write (a listed set reads numbers from the entries), and the reply says what `local` leaves
    /// behind, which the page has already said before asking.
    fn add_bot(&self, body: &[u8]) -> Response {
        let _saving = self.save_lock();
        let Ok(request) = serde_json::from_slice::<BotRequest>(body) else {
            return Response::refused(400);
        };
        let id = request.id.trim().to_string();
        if !crate::bots::valid_library_name(&id) {
            return bad_request(format!(
                "{id:?} is not usable as a bot id: letters, digits, dashes and underscores, 1 to \
                 64 of them, because it names the bot's files and starts every session id it has"
            ));
        }
        let path = self.config_path();
        let mut doc = match document::read(&path) {
            Ok(doc) => doc,
            Err(e) => return bad_request(e.to_string()),
        };
        let ids = document::bot_ids(&doc);
        if let Some(taken) = ids.iter().find(|known| known.eq_ignore_ascii_case(&id)) {
            return bad_request(format!(
                "{id:?} is taken: config.toml already has the bot {taken:?}, and ids are told \
                 apart ignoring case"
            ));
        }
        let first = ids.is_empty();
        let base = match AppConfig::parse(&doc.to_string()) {
            Ok(base) => base,
            Err(e) => return bad_request(format!("config.toml: {e}")),
        };
        if let Err(e) = document::add_bot(&mut doc, &id) {
            return bad_request(e.to_string());
        }
        if first {
            if let Some(Setting::Text(number)) = document::get(&doc, "whatsapp.phone_number_id") {
                if !number.trim().is_empty() {
                    let moved = document::set(&mut doc, "whatsapp.phone_number_id", Setting::Unset)
                        .and_then(|()| {
                            document::set_bot(
                                &mut doc,
                                &id,
                                "whatsapp_numbers",
                                Setting::List(vec![number.trim().to_string()]),
                            )
                        });
                    if let Err(e) = moved {
                        return bad_request(e.to_string());
                    }
                }
            }
        }
        if let Err(e) = self.would_start(&doc) {
            return bad_request(e);
        }
        if let Err(e) = document::write(&path, &doc) {
            return bad_request(e.to_string());
        }
        let leaves_behind = first.then(|| left_by_local(&base, &id));
        Response::json(
            200,
            &serde_json::json!({ "added": id, "leaves_behind": leaves_behind }),
        )
    }

    /// S5o: writes `flow = "<flow>"` into the bot's entry, under the save lock and through the
    /// load check, as a save of that key from the page would.
    ///
    /// S5 review 2: whether the bot has a default is read again here, under the lock. The caller
    /// looked before taking it, so a default saved in between (from the Bot tab, or by another
    /// first save) is kept rather than overwritten.
    // shortcut: String errors like the rest of the admin (with `a_usable_name` and
    // `to_bot_setting`), typed when cleanup Phase 4 (ns-settings) moves this out.
    fn make_default(&self, bot: &str, flow: &str) -> Result<Defaulted, String> {
        let _saving = self.save_lock();
        let path = self.config_path();
        let mut doc = document::read(&path).map_err(|e| e.to_string())?;
        let now = AppConfig::parse(&doc.to_string()).map_err(|e| format!("config.toml: {e}"))?;
        if let Some(kept) = default_flow(&now, Some(bot)) {
            return Ok(Defaulted::Kept(kept));
        }
        document::set_bot(&mut doc, bot, "flow", Setting::Text(flow.to_string()))
            .map_err(|e| e.to_string())?;
        self.would_start(&doc)?;
        document::write(&path, &doc).map_err(|e| e.to_string())?;
        Ok(Defaulted::Made)
    }

    /// S5m: removes one `[[bots]]` entry. Its files stay on disk, listed in the reply, and adding
    /// the id again picks them up. Removing the last one makes the process the one bot `local`
    /// again, and its one WhatsApp number goes back to `[whatsapp] phone_number_id`. Whatever
    /// the loader refuses afterwards is refused here, and nothing changes.
    fn remove_bot(&self, body: &[u8]) -> Response {
        let _saving = self.save_lock();
        let Ok(request) = serde_json::from_slice::<BotRequest>(body) else {
            return Response::refused(400);
        };
        let id = request.id.trim().to_string();
        let path = self.config_path();
        let mut doc = match document::read(&path) {
            Ok(doc) => doc,
            Err(e) => return bad_request(e.to_string()),
        };
        let base = match AppConfig::parse(&doc.to_string()) {
            Ok(base) => base,
            Err(e) => return bad_request(format!("config.toml: {e}")),
        };
        let removed = match document::remove_bot(&mut doc, &id) {
            Ok(removed) => removed,
            Err(e) => return bad_request(e.to_string()),
        };
        if document::bot_ids(&doc).is_empty() {
            let numbers: Vec<String> = removed
                .get("whatsapp_numbers")
                .and_then(toml_edit::Item::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            match numbers.as_slice() {
                [] => {}
                [one] => {
                    if let Err(e) = document::set(
                        &mut doc,
                        "whatsapp.phone_number_id",
                        Setting::Text(one.clone()),
                    ) {
                        return bad_request(e.to_string());
                    }
                }
                more => {
                    return bad_request(format!(
                        "{id} is the last bot and answers {} WhatsApp numbers; with no bots \
                         config.toml answers one. Take the others off it first.",
                        more.len()
                    ))
                }
            }
        }
        if let Err(e) = self.would_start(&doc) {
            return bad_request(e);
        }
        if let Err(e) = document::write(&path, &doc) {
            return bad_request(e.to_string());
        }
        Response::json(
            200,
            &serde_json::json!({
                "removed": id,
                "left_on_disk": left_by_bot(&self.root, &base, &id),
                // S5 review: what went with the entry and does not come back when the id is added
                // again, so the admin is not told only what stays.
                "settings_gone": removed
                    .iter()
                    .map(|(key, _)| key)
                    .filter(|key| *key != "id")
                    .collect::<Vec<_>>(),
            }),
        )
    }

    fn save_secret(&self, body: &[u8]) -> Response {
        let _saving = self.save_lock();
        let Ok(request) = serde_json::from_slice::<SecretRequest>(body) else {
            return Response::refused(400);
        };
        if let Some(refused) = refuse_the_page_token(&request.name) {
            return refused;
        }
        if request.value.is_empty() {
            return bad_request("a value was not given".to_string());
        }
        // S1: under serve the file only, so the process reads the key from it as it is now.
        let set = match self.hooks.secrets() {
            SecretsMode::FileOnly => secrets::set_in_file,
            SecretsMode::FileAndProcess => secrets::set,
        };
        match set(&self.root, &request.name, &request.value) {
            // Deliberately nothing about the value, not even its length.
            Ok(()) => Response::json(200, &serde_json::json!({ "set": request.name })),
            Err(e) => bad_request(e),
        }
    }

    fn remove_secret(&self, body: &[u8]) -> Response {
        let _saving = self.save_lock();
        let Ok(request) = serde_json::from_slice::<SecretRequest>(body) else {
            return Response::refused(400);
        };
        if let Some(refused) = refuse_the_page_token(&request.name) {
            return refused;
        }
        // S5j: under jwt `ns-app serve` does not start without every key `[auth]` names
        // (`factory::signing_keys`), so removing one is refused first, naming why. Page plan 3e
        // (Q12): any other key the configuration still names, Shared's or a bot's, is refused
        // too, naming who; a key nothing names goes. A config that does not read is a refusal,
        // not a licence: this cannot tell what it names.
        let survey = match self.survey() {
            Ok(survey) => survey,
            Err(e) => {
                return bad_request(format!(
                    "cannot tell who uses {} while the configuration does not read ({e}), \
                     so it is left alone",
                    request.name
                ))
            }
        };
        if survey.base.serve.auth == crate::config::AuthMode::Jwt
            && survey
                .base
                .auth
                .signing_key_envs
                .iter()
                .any(|env| env.trim() == request.name)
        {
            return bad_request(format!(
                "{} is a signing key [auth] names, and under serve.auth = \"jwt\" ns-app serve \
                 does not start without it. Take it out of [auth] signing_key_envs first.",
                request.name
            ));
        }
        let named: Vec<secrets::Reference> = survey
            .named
            .iter()
            .filter(|r| r.name == request.name.trim())
            .cloned()
            .collect();
        if !named.is_empty() {
            return bad_request(still_named(request.name.trim(), &named, &survey.bot_ids));
        }
        match secrets::remove(&self.root, &request.name) {
            Ok(()) => Response::json(200, &serde_json::json!({ "removed": request.name })),
            Err(e) => bad_request(e),
        }
    }
}

impl Admin {
    /// `POST /api/bot/key` (page plan 3e): a key pasted into one bot's key field. The variable is
    /// the field's own when the page made it for this bot and nothing else names it (the paste
    /// replaces its value, Q11); else a new `NS_BOT_{ID}_{PURPOSE}`, numbered past every name in
    /// `.env`, exported, or named by the config. The field is set to it and the document must
    /// load; then `.env` (the file only under serve), then `config.toml`. The answer names the
    /// variable, never the value.
    fn paste_key(&self, body: &[u8]) -> Response {
        let _saving = self.save_lock();
        let Ok(request) = serde_json::from_slice::<BotKeyRequest>(body) else {
            return Response::refused(400);
        };
        let (id, field) = (request.bot.trim(), request.path.trim());
        if !KEY_FIELDS.contains(&field) {
            return bad_request(format!(
                "{field} is not a key field of a bot: a key is pasted into {}",
                KEY_FIELDS.join(" or ")
            ));
        }
        // A pasted key often carries the line break or space it was copied with; a key never
        // does, and the provider would refuse one with it.
        let value = request.value.trim();
        if value.is_empty() {
            return bad_request("a value was not given".to_string());
        }
        let path = self.config_path();
        let mut doc = match document::read(&path) {
            Ok(doc) => doc,
            Err(e) => return bad_request(e.to_string()),
        };
        if !document::bot_ids(&doc).iter().any(|known| known == id) {
            return bad_request(format!(
                "no bot {id}: config.toml has no [[bots]] entry with that id"
            ));
        }
        let survey = match self.survey() {
            Ok(survey) => survey,
            Err(e) => {
                return bad_request(format!(
                    "cannot tell which variables are taken while the configuration does not \
                     read ({e}), so no key is saved"
                ))
            }
        };
        let Some(first) = pasted_key_name(id, field, &|_: &str| false) else {
            return bad_request(format!("{field} is not a key field of a bot"));
        };
        let page_made = |name: &str| {
            name == first
                || name
                    .strip_prefix(first.as_str())
                    .and_then(|rest| rest.strip_prefix('_'))
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        };
        let this_bot = format!("bots.{id}.");
        let current = match document::bot_get_path(&doc, id, field) {
            Some(Setting::Text(name)) => Some(name.trim().to_string()),
            _ => None,
        };
        let reused = current.filter(|name| {
            page_made(name)
                && survey
                    .named
                    .iter()
                    .filter(|r| r.name == *name)
                    .all(|r| r.path.starts_with(&this_bot))
        });
        let name = match reused {
            Some(name) => name,
            None => {
                let in_file = secrets::read(&self.root.join(secrets::SECRETS_FILE));
                let taken = |name: &str| {
                    in_file.contains_key(name)
                        || (self.is_set)(name)
                        || survey.named.iter().any(|r| r.name == name)
                };
                match pasted_key_name(id, field, &taken) {
                    Some(name) => name,
                    None => return bad_request(format!("{field} is not a key field of a bot")),
                }
            }
        };
        if let Err(e) = document::set_bot_path(&mut doc, id, field, Setting::Text(name.clone())) {
            return bad_request(e.to_string());
        }
        if let Err(e) = self.would_start(&doc) {
            return bad_request(e);
        }
        let set = match self.hooks.secrets() {
            SecretsMode::FileOnly => secrets::set_in_file,
            SecretsMode::FileAndProcess => secrets::set,
        };
        if let Err(e) = set(&self.root, &name, value) {
            return bad_request(e);
        }
        if let Err(e) = document::write(&path, &doc) {
            return bad_request(format!(
                "the key is saved in {} as {name}, but config.toml could not be written ({e}): \
                 {name} stays in the vault, named by nothing, and {id} keeps the key it had",
                secrets::SECRETS_FILE
            ));
        }
        // Deliberately nothing about the value, not even its length.
        Response::json(
            200,
            &serde_json::json!({ "bot": id, "path": field, "name": name }),
        )
    }
}

/// Who names a variable (page plan 3e): the bots whose entry names it, by the `bots.<id>.` its
/// path starts with, in their order; and whether Shared does (any other path but the test
/// chat's own, which owns nothing).
struct Owners {
    bots: Vec<String>,
    shared: bool,
}

impl Owners {
    fn of(references: &[secrets::Reference], ids: &[String]) -> Self {
        let of_bot = |path: &str| {
            ids.iter().find(|id| {
                path.strip_prefix("bots.")
                    .and_then(|rest| rest.strip_prefix(id.as_str()))
                    .is_some_and(|rest| rest.starts_with('.'))
            })
        };
        let mut owners = Owners {
            bots: Vec::new(),
            shared: false,
        };
        for id in ids {
            if references
                .iter()
                .any(|r| of_bot(&r.path).is_some_and(|bot| bot == id))
            {
                owners.bots.push(id.clone());
            }
        }
        owners.shared = references
            .iter()
            .any(|r| r.path != nssettings::secrets::TEST_CHAT_PATH && of_bot(&r.path).is_none());
        owners
    }
}

/// Why a variable the configuration still names is not removed (page plan 3e, Q12): who names
/// it, and where.
fn still_named(name: &str, references: &[secrets::Reference], ids: &[String]) -> String {
    let owners = Owners::of(references, ids);
    let mut who: Vec<String> = Vec::new();
    if !owners.bots.is_empty() {
        who.push(and_list(&owners.bots));
    }
    if owners.shared {
        who.push("Shared, so of every bot not on its own key".to_string());
    }
    let mut paths: Vec<&str> = Vec::new();
    for r in references {
        if !paths.contains(&r.path.as_str()) {
            paths.push(&r.path);
        }
    }
    let them = if owners.bots.len() + usize::from(owners.shared) > 1 {
        "them"
    } else {
        "it"
    };
    format!(
        "{name} is the key of {} ({}); give {them} another first",
        who.join(", and of "),
        paths.join(", ")
    )
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// Per Shared path a bot may set for itself, the bots whose entry sets it (page plan 3e, 3f): every
/// `PerBot::Override` path, and the Shared path each stand-in bot field stands for (`model` for
/// `llm.emitter.model`).
fn overrides_of(doc: &toml_edit::DocumentMut, base: &AppConfig) -> serde_json::Value {
    let mut overrides = serde_json::Map::new();
    for field in schema::fields() {
        let (shared, set_by): (&str, Vec<&str>) = match (field.per_bot, field.shared) {
            (schema::PerBot::Override, _) => (
                field.path,
                base.bots
                    .iter()
                    .map(|b| b.id.as_str())
                    .filter(|id| document::bot_get_path(doc, id, field.path).is_some())
                    .collect(),
            ),
            (schema::PerBot::Shared, Some(shared)) => (
                shared,
                base.bots
                    .iter()
                    .map(|b| b.id.as_str())
                    .filter(|id| document::bot_get(doc, id, field.path).is_some())
                    .collect(),
            ),
            (schema::PerBot::Shared, None) => continue,
        };
        overrides.insert(shared.to_string(), serde_json::json!(set_by));
    }
    serde_json::Value::Object(overrides)
}

/// The page's own token is not a value the page sets or removes (C3): a page that could replace
/// the credential it is opened with could lock out every other tab, or be kept open by whoever
/// set it. It is rotated by removing it from `.env` by hand and restarting (3e).
fn refuse_the_page_token(name: &str) -> Option<Response> {
    // Fix review 8: Windows variable names ignore case, so `ns_admin_token` is the same one.
    name.trim().eq_ignore_ascii_case(ADMIN_TOKEN_VAR).then(|| {
        bad_request(format!(
            "{ADMIN_TOKEN_VAR} is this page's own token, so the page neither sets nor removes \
             it. To rotate it, take it out of {} by hand and restart.",
            secrets::SECRETS_FILE
        ))
    })
}

/// The page's own token is never the variable a key field names (review S3), Shared's or a
/// bot's: the provider, channel or store would be sent the credential this page is opened with.
fn refuse_the_page_token_as_a_key(field: &schema::Field, setting: &Setting) -> Option<Response> {
    let names_a_variable = field.kind == schema::Kind::EnvName || field.path.ends_with("_env");
    match setting {
        Setting::Text(name)
            if names_a_variable && name.trim().eq_ignore_ascii_case(ADMIN_TOKEN_VAR) =>
        {
            Some(bad_request(format!(
                "{ADMIN_TOKEN_VAR} is this page's own token, so {} cannot name it: whatever \
                 reads {} would be sent the page's credential. Name a variable of its own.",
                field.path, field.path
            )))
        }
        _ => None,
    }
}

/// What the one bot `local` leaves behind when the first `[[bots]]` entry is added (S5l): its
/// learned rules and ledger, read by no listed bot (each has its own), and its conversations,
/// learned from by no bot unless the new one is `local` too.
fn left_by_local(base: &AppConfig, id: &str) -> Vec<String> {
    let (learned, ledger) = crate::bots::bot_paths(&base.evolution, id);
    let mut left = vec![
        format!(
            "{}: the rules learned so far; {id} learns into {learned}",
            base.evolution.learned_path
        ),
        format!(
            "{}: the evolution ledger; {id} keeps {ledger}",
            base.evolution.ledger_path
        ),
    ];
    if id != crate::DEFAULT_BOT {
        left.push(format!(
            "the conversations under {}/: no bot learns from them (a bot with id {} would)",
            crate::DEFAULT_BOT,
            crate::DEFAULT_BOT
        ));
    }
    left
}

/// config.toml as parsed, or its defaults when it does not read: the flow list still draws, and
/// the save that follows says what is wrong with the file.
fn config_toml(root: &Path) -> AppConfig {
    let text = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    AppConfig::parse(&text).unwrap_or_default()
}

/// What a first save's [`Admin::make_default`] did (S5o).
#[derive(Debug, PartialEq)]
enum Defaulted {
    /// The flow saved is now the bot's default.
    Made,
    /// The bot had a default by the time the lock was taken; it stays.
    Kept(String),
}

/// The flow a bot runs (S5o): its own `flow`, else config.toml's `[library] flow`; for the shared
/// library (no bot), config.toml's. None when neither names one.
fn default_flow(config: &AppConfig, bot: Option<&str>) -> Option<String> {
    let own = bot
        .and_then(|id| config.bots.iter().find(|b| b.id == id))
        .and_then(|b| b.flow.clone());
    own.or_else(|| config.library.flow.clone())
        .filter(|f| !f.trim().is_empty())
}

/// What the flow list and the bot's row warn about (S5o): flows in its folder and no default, so
/// ns-app runs none of them; or a default that is switched off, so ns-app runs no flow. Never a
/// refusal: what is in a folder does not stop startup.
fn flow_warning(root: &Path, config: &AppConfig, bot: &str) -> Option<String> {
    // S5 review 2: an id written by hand that is no usable name never becomes a path; the loader
    // refuses that config.toml, and the row says so.
    if !crate::bots::valid_library_name(bot) {
        return None;
    }
    let own = crate::bots::bot_flow_root(root, bot);
    match default_flow(config, Some(bot)) {
        None => {
            let n = crate::flowlib::list(&own).map(|f| f.len()).unwrap_or(0);
            (n > 0).then(|| {
                format!(
                    "{n} flow{} and no default: ns-app runs none of {}. Make one the default.",
                    if n == 1 { "" } else { "s" },
                    if n == 1 { "it" } else { "them" }
                )
            })
        }
        Some(flow) => {
            let found = match crate::flowlib::load(&own, &flow, None) {
                Ok(Some(found)) => Some(found),
                _ => crate::flowlib::load(root, &flow, None).ok().flatten(),
            };
            found
                .filter(|f| f.disabled)
                .map(|_| format!("its default {flow} is switched off: ns-app runs no flow"))
        }
    }
}

/// How many flows a bot keeps in its folder while it has no default (S5o), for its row.
fn flows_without_default(root: &Path, config: &AppConfig, bot: &str) -> usize {
    if default_flow(config, Some(bot)).is_some() || !crate::bots::valid_library_name(bot) {
        return 0;
    }
    crate::flowlib::list(&crate::bots::bot_flow_root(root, bot)).map_or(0, |f| f.len())
}

/// What a removed bot leaves on disk (S5m): its learned file, its ledger and `bots/<id>/` when
/// they are there, and always its conversations, kept in the one store under `<id>/`. Adding the
/// id again picks all of it up.
fn left_by_bot(root: &Path, base: &AppConfig, id: &str) -> Vec<String> {
    let mut left = Vec::new();
    // S5 review 2: an id written by hand that is no usable name never becomes a path.
    if crate::bots::valid_library_name(id) {
        let (learned, ledger) = crate::bots::bot_paths(&base.evolution, id);
        left.extend(
            [learned, ledger]
                .into_iter()
                .filter(|p| root.join(p).exists()),
        );
        if crate::bots::bot_flow_root(root, id).exists() {
            left.push(format!("{}/{}/", crate::bots::BOT_DIR, id));
        }
    }
    left.push(format!(
        "its conversations under {id}/, in {}",
        base.store.path
    ));
    left
}

/// A bot's provider account (page plan 3c), as the Shared paths a bot writes in its entry: the keys
/// `nssettings::bots` reads as "this bot has its own account". A reset of one resets them all.
const ACCOUNT_PATHS: [&str; 7] = [
    "llm.provider",
    "llm.base_url",
    "llm.api_key_env",
    "llm.emitter.base_url",
    "llm.emitter.api_key_env",
    "llm.summarizer.base_url",
    "llm.summarizer.api_key_env",
];

/// The bot fields a key can be pasted into (page plan 3e), the variable each names.
const KEY_FIELDS: [&str; 2] = ["llm.api_key_env", "telegram_token_env"];

/// The flow-naming fields: their value names a directory under `flows/` or `bots/<id>/flows/`,
/// joined onto a path like a persona's name is.
const FLOW_PATHS: [&str; 4] = ["flow", "rest_flow", "library.flow", "library.rest_flow"];

/// A `[library]` field carries a name that becomes a file name, so its
/// value is checked the way the loader checks it. Every other field's value
/// is only ever a value.
fn library_names_are_usable(field: &schema::Field, setting: &Setting) -> Result<(), String> {
    let names: Vec<&String> = match (field.kind, setting) {
        (schema::Kind::PersonaRef, Setting::Text(name)) => vec![name],
        (schema::Kind::ModuleRefs, Setting::List(names)) => names.iter().collect(),
        (schema::Kind::Text, Setting::Text(name)) if FLOW_PATHS.contains(&field.path) => {
            vec![name]
        }
        _ => return Ok(()),
    };
    for name in names {
        if !library::valid_name(name) {
            return Err(format!(
                "{name:?} is not usable as a library name: letters, digits, dashes and \
                 underscores, because it names a file under personas/, modules/ or flows/"
            ));
        }
    }
    Ok(())
}

fn bad_request(detail: String) -> Response {
    Response::json(400, &serde_json::json!({ "error": detail }))
}

/// H3, S5m (owner, 7 Dec: renaming changes only the name). A bot's id names its learned file,
/// its ledger and `bots/<id>/`, starts every session id it has had, and is the token's `bot`
/// claim, so changing it would leave all of that under a name nothing answers to. The route
/// exists only to say that in words, and to point at the name, which is what Rename changes.
fn refuse_rename() -> Response {
    bad_request(
        "a bot's id cannot change: it names its learned file, its ledger and bots/<id>/, starts \
         every session id it has had, and is what its tokens name. Rename changes its name \
         instead (the name field), a label only this page shows."
            .to_string(),
    )
}

/// Every field's current value in this file, for the page to fill its forms in.
/// A `[datastore]` as `bots::datastore_of` reads it, or `None` when there is none or it does
/// not check: a section that does not check is refused at save and named at startup, and the
/// survey only needs the key variables of one that would run.
fn resolved_datastore(base_text: &str, id: &str) -> Option<nsdatastore::DatastoreConfig> {
    crate::bots::datastore_of(base_text, id).ok().flatten()
}

fn values_of(doc: &toml_edit::DocumentMut) -> serde_json::Value {
    let mut values = serde_json::Map::new();
    for field in schema::fields().filter(|f| f.owner == schema::Owner::Config) {
        values.insert(
            field.path.to_string(),
            setting_json(document::get(doc, field.path)),
        );
    }
    serde_json::Value::Object(values)
}

/// A value as the page reads it: null for one that is not written.
fn setting_json(setting: Option<Setting>) -> serde_json::Value {
    match setting {
        Some(Setting::Text(s)) => serde_json::Value::String(s),
        Some(Setting::Number(n)) => serde_json::Value::from(n),
        Some(Setting::Flag(b)) => serde_json::Value::Bool(b),
        Some(Setting::List(items)) => serde_json::Value::from(items),
        Some(Setting::Unset) | None => serde_json::Value::Null,
    }
}

/// Adds `.env` to `.gitignore` if it is not already covered, so the first
/// secret written is not the one that gets committed. Silent if there is no
/// `.gitignore`: a directory that is not a repository needs no line.
pub fn keep_secrets_out_of_git(root: &Path) {
    let path = root.join(".gitignore");
    let Ok(text) = std::fs::read_to_string(&path) else {
        return;
    };
    let covered = text
        .lines()
        .map(str::trim)
        .any(|line| line == secrets::SECRETS_FILE || line == "/.env" || line == ".env*");
    if covered {
        return;
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(&path) {
        let _ = writeln!(
            file,
            "\n# Values for the variables the config names, written by `ns-app admin`.\n/{}",
            secrets::SECRETS_FILE
        );
    }
}

/// The tests' presence check: the process environment itself, as `ns-app` answers it.
// Tests read the environment directly; clippy has no in-tests switch for disallowed_methods.
#[cfg(test)]
#[allow(clippy::disallowed_methods)]
fn process_is_set() -> IsSet {
    Arc::new(|name| std::env::var_os(name).is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn admin(root: &Path) -> Arc<Admin> {
        Arc::new(Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: crate::process_is_set(),
            chats: Default::default(),
            hooks: Arc::new(Standalone),
        })
    }

    /// Binds the page on `listen` over the folder `root`, with no exported token.
    async fn bind_in(root: &Path, listen: String) -> Result<Bound, std::io::Error> {
        bind(&listen, root, None).await
    }

    fn request(method: &str, path: &str, token: Option<&str>, body: &str) -> Request {
        Request {
            method: method.into(),
            target: path.into(),
            headers: token
                .map(|t| vec![("authorization".into(), format!("Bearer {t}"))])
                .unwrap_or_default(),
            body: body.as_bytes().to_vec(),
            keep_alive: false,
        }
    }

    /// C2a, hazard 5: the page's socket is loopback only, refused by address before any bind,
    /// and a port another process holds is refused with the address in front; port 0 reports the
    /// port it got.
    #[tokio::test]
    async fn bind_refuses_off_loopback_and_a_taken_port_and_reports_its_address() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bind = |listen: String| bind_in(dir.path(), listen);
        let Err(remote) = bind("0.0.0.0:0".into()).await else {
            panic!("a page off loopback was bound");
        };
        assert_eq!(remote.kind(), std::io::ErrorKind::PermissionDenied);
        assert!(remote.to_string().contains("loopback only"), "{remote}");

        let bound = bind("127.0.0.1:0".into())
            .await
            .expect("a free loopback port");
        let addr = bound.local_addr();
        assert_ne!(addr.port(), 0, "the port the system chose");
        let Err(taken) = bind(addr.to_string()).await else {
            panic!("a taken port was bound twice");
        };
        assert!(taken.to_string().starts_with(&addr.to_string()), "{taken}");
    }

    #[tokio::test]
    async fn every_api_call_needs_the_token_and_the_page_does_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        // The page carries no data of its own.
        assert_eq!(
            route(&admin, &request("GET", "/", None, "")).await.status,
            200
        );
        for (method, path) in [
            ("GET", "/api/state"),
            ("GET", "/api/vault"),
            ("GET", "/api/library"),
            ("POST", "/api/library"),
            ("POST", "/api/settings"),
            ("POST", "/api/secret"),
            ("POST", "/api/secret/remove"),
            ("POST", "/api/bot"),
            ("POST", "/api/bot/remove"),
            ("POST", "/api/bot/rename"),
        ] {
            let refused = route(&admin, &request(method, path, None, "{}")).await;
            assert_eq!(refused.status, 401, "{method} {path}");
            let wrong = route(&admin, &request(method, path, Some("guess"), "{}")).await;
            assert_eq!(wrong.status, 401, "{method} {path}");
        }
    }

    #[tokio::test]
    async fn the_flow_editor_is_served_without_the_token() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let page = route(&admin, &request("GET", "/flows", None, "")).await;
        assert_eq!(page.status, 200);
        let html = String::from_utf8(page.body).expect("the page is UTF-8");
        // The editor is the shell's Flows tab; its script is an asset of its own.
        let script = route(&admin, &request("GET", "/ui/flows.js", None, "")).await;
        assert_eq!(script.status, 200);
        let js = String::from_utf8(script.body).expect("the script is UTF-8");
        assert!(html.contains("Flows"), "the editor");
        assert!(js.contains("/api/flows"), "the flows endpoints it calls");
        assert!(!html.contains("/admin/api"), "no call to the old paths");
        assert!(!js.contains("/admin/api"), "no call to the old paths");
    }

    /// UI-1. Every asset the shell loads is served without the token, as
    /// what it is, and never cached: the binary is the only copy.
    #[tokio::test]
    async fn each_asset_is_served_without_the_token_with_its_type_and_no_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        for (name, content_type) in [
            ("app.css", "text/css; charset=utf-8"),
            ("settings.js", "text/javascript; charset=utf-8"),
            ("flows.js", "text/javascript; charset=utf-8"),
        ] {
            let path = format!("/ui/{name}");
            let asset = route(&admin, &request("GET", &path, None, "")).await;
            assert_eq!(asset.status, 200, "{path}");
            assert_eq!(asset.content_type, content_type, "{path}");
            assert!(
                asset
                    .headers
                    .iter()
                    .any(|(k, v)| k == "cache-control" && v == "no-store"),
                "{path} is not cached"
            );
            assert!(!asset.body.is_empty(), "{path}");
        }
    }

    /// UI-1. The asset list and the shell cannot drift apart: every name it
    /// serves is one the shell loads.
    #[test]
    fn the_shell_loads_every_asset_it_is_served_with() {
        for (name, _, _) in ASSETS {
            let quoted = format!("\"{name}\"");
            let linked = format!("/ui/{name}");
            assert!(
                SHELL.contains(&quoted) || SHELL.contains(&linked),
                "the shell loads {name}"
            );
        }
    }

    /// UI-1. Only the listed names, exactly, and only by GET; with the token
    /// or without, anything else under /ui/ is not there.
    #[tokio::test]
    async fn an_unknown_asset_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        for path in [
            "/ui/x",
            "/ui/",
            "/ui/flows.js/",
            "/ui/FLOWS.JS",
            "/ui/../mod.rs",
            "/ui/index.html",
        ] {
            for token in [None, Some("the-token")] {
                let refused = route(&admin, &request("GET", path, token, "")).await;
                assert_eq!(refused.status, 404, "{path}");
            }
        }
        let posted = route(&admin, &request("POST", "/ui/flows.js", None, "")).await;
        assert_eq!(posted.status, 404, "an asset is only read");
    }

    /// UI-1. A bot's editor is the shell with its `?bot=`: the
    /// address keeps it, and the shell's scripts read it from there.
    #[tokio::test]
    async fn flows_with_a_bot_serves_the_shell() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let page = route(&admin, &request("GET", "/flows?bot=acme", None, "")).await;
        assert_eq!(page.status, 200);
        assert_eq!(page.content_type, "text/html; charset=utf-8");
        assert_eq!(page.body, SHELL.as_bytes());
        let root = route(&admin, &request("GET", "/", None, "")).await;
        assert_eq!(root.body, SHELL.as_bytes(), "one page for both addresses");
    }

    /// A flow document with no roles, as the editor posts it.
    fn flow_body(id: &str, version: u32) -> String {
        serde_json::json!({
            "id": id, "version": version, "roles": {}, "required_roles": [],
            "actions": [], "fast_path": [], "reply_template": null
        })
        .to_string()
    }

    /// Two bots, `acme` and `beta`, as `[[bots]]` entries of config.toml.
    fn two_bots() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[[bots]]\nid = \"acme\"\n[[bots]]\nid = \"beta\"\n",
        )
        .expect("config.toml");
        dir
    }

    /// S5d. A bot's flows are its own: the same id saved for two bots is two files, in
    /// `bots/<id>/flows/`, and each bot's list shows only its own.
    #[tokio::test]
    async fn each_bot_saves_and_lists_its_own_flows() {
        let dir = two_bots();
        let admin = admin(dir.path());
        let call = |method: &'static str, path: String, body: String| {
            let admin = admin.clone();
            async move { route(&admin, &request(method, &path, Some("the-token"), &body)).await }
        };
        let saved = call(
            "POST",
            "/api/flows/orders?bot=acme".into(),
            flow_body("orders", 1),
        )
        .await;
        assert_eq!(
            saved.status,
            200,
            "{}",
            String::from_utf8_lossy(&saved.body)
        );
        let saved = call(
            "POST",
            "/api/flows/orders?bot=beta".into(),
            flow_body("orders", 1),
        )
        .await;
        assert_eq!(saved.status, 200, "beta's v1 is not acme's v1");
        let saved = call(
            "POST",
            "/api/flows/returns?bot=acme".into(),
            flow_body("returns", 1),
        )
        .await;
        assert_eq!(saved.status, 200);
        for id in ["acme", "beta"] {
            assert!(dir
                .path()
                .join("bots")
                .join(id)
                .join("flows")
                .join("orders")
                .join("1.json")
                .is_file());
        }
        assert!(
            !dir.path().join("flows").exists(),
            "nothing lands in the shared library"
        );
        let listed = |response: Response| -> Vec<String> {
            let body: serde_json::Value = serde_json::from_slice(&response.body).expect("JSON");
            body["flows"]
                .as_array()
                .expect("a list")
                .iter()
                .map(|f| f["id"].as_str().unwrap_or_default().to_string())
                .collect()
        };
        let acme = call("GET", "/api/flows?bot=acme".into(), String::new()).await;
        assert_eq!(listed(acme), ["orders", "returns"]);
        let beta = call("GET", "/api/flows?bot=beta".into(), String::new()).await;
        assert_eq!(listed(beta), ["orders"]);
        let shared = call("GET", "/api/flows".into(), String::new()).await;
        assert!(
            listed(shared).is_empty(),
            "no bot named: the shared library"
        );
    }

    /// S5d. A bot no `[[bots]]` entry lists, or a name that is not one, is refused before any file
    /// is touched.
    #[tokio::test]
    async fn flows_of_an_unknown_bot_are_refused() {
        let dir = two_bots();
        let admin = admin(dir.path());
        for (method, path, body) in [
            ("GET", "/api/flows?bot=nobody", String::new()),
            (
                "POST",
                "/api/flows/orders?bot=nobody",
                flow_body("orders", 1),
            ),
            ("POST", "/api/try/seed?bot=nobody", "{}".to_string()),
        ] {
            let refused = route(&admin, &request(method, path, Some("the-token"), &body)).await;
            assert_eq!(refused.status, 404, "{method} {path}");
        }
        let bad = route(
            &admin,
            &request("GET", "/api/flows?bot=..%2Facme", Some("the-token"), ""),
        )
        .await;
        assert_eq!(bad.status, 400);
        assert!(!dir.path().join("bots").join("nobody").exists());
    }

    /// S5d. `?company=` from a page loaded before S5 is refused, on the flow routes and the test
    /// chat alike, rather than read as the shared library; nothing is written.
    #[tokio::test]
    async fn a_request_naming_a_company_is_refused() {
        let dir = two_bots();
        let admin = admin(dir.path());
        for (method, path, body) in [
            ("GET", "/api/flows?company=acme", String::new()),
            (
                "POST",
                "/api/flows/orders?company=acme",
                flow_body("orders", 1),
            ),
            ("POST", "/api/try/seed?company=acme", "{}".to_string()),
        ] {
            let refused = route(&admin, &request(method, path, Some("the-token"), &body)).await;
            assert_eq!(refused.status, 400, "{method} {path}");
            assert!(
                body_text(&refused).contains("?bot="),
                "{}",
                body_text(&refused)
            );
        }
        assert!(
            !dir.path().join("flows").exists(),
            "nothing in the shared library"
        );
        assert!(
            !dir.path().join("bots").exists(),
            "nothing in a bot's folder"
        );
    }

    /// S5d. With no `[[bots]]` the one bot `local` has no folder of its own: its flows are the
    /// shared library's, and `?bot=local` is refused like any id no entry lists.
    #[tokio::test]
    async fn a_bot_named_in_no_bots_entry_has_no_flow_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let refused = route(
            &admin,
            &request("GET", "/api/flows?bot=local", Some("the-token"), ""),
        )
        .await;
        assert_eq!(refused.status, 404);
        assert!(
            body_text(&refused).contains("[[bots]]"),
            "{}",
            body_text(&refused)
        );
        assert!(!dir.path().join("bots").exists());
    }

    /// S5d. `/api/state` lists config.toml's bots as objects with an id, in the order listed.
    #[tokio::test]
    async fn the_state_lists_bots_as_objects_with_an_id() {
        let dir = two_bots();
        let admin = admin(dir.path());
        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        let ids: Vec<&str> = answered["bots"]
            .as_array()
            .expect("a list")
            .iter()
            .map(|b| b["id"].as_str().expect("an id"))
            .collect();
        assert_eq!(ids, ["acme", "beta"]);
    }

    /// S5d. "load sample flows" in a bot's editor writes into that bot's folder.
    #[tokio::test]
    async fn sample_flows_load_into_the_bot() {
        let dir = two_bots();
        let admin = admin(dir.path());
        let seeded = route(
            &admin,
            &request("POST", "/api/try/seed?bot=acme", Some("the-token"), "{}"),
        )
        .await;
        assert_eq!(
            seeded.status,
            200,
            "{}",
            String::from_utf8_lossy(&seeded.body)
        );
        let acme = dir.path().join("bots").join("acme").join("flows");
        assert!(acme.join("order_status").join("1.json").is_file());
        assert!(acme.join("returns").join("1.json").is_file());
        assert!(!dir.path().join("bots").join("beta").exists());
    }

    /// S5e, UI-1, page plan P5 (Q7). The shell's bar holds the places (Bots, Conversations,
    /// Customers, Shared) instead of the tabs and the bot picker; a bot's flow editor is the
    /// shell's own container, reached from the bot's address, which view.mjs reads.
    #[tokio::test]
    async fn the_shell_carries_the_flows_tab_and_the_bot_picker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let page = route(&admin, &request("GET", "/", None, "")).await;
        let html = String::from_utf8(page.body).expect("the page is UTF-8");
        for place in [
            "#/bots",
            "#/conversations",
            "#/customers",
            "#/shared/settings",
        ] {
            assert!(
                html.contains(&format!(r#"href="{place}""#)),
                "the bar's place {place}"
            );
        }
        assert!(html.contains(r#"id="flows-app""#), "the editor's container");
        assert!(!html.contains(r#"id="shell-bot""#), "no bot picker");
        assert!(
            html.contains("/ui/view.mjs") && html.contains("editorAddress(next, location.search)"),
            "the editor's bot follows the address"
        );
        assert!(!html.contains("<iframe"), "no editor in a frame");
    }

    /// S5j: under jwt the keys tokens are signed with are config.toml's, listed on the Keys tab as
    /// the current and the previous one; removing one `[auth]` names is refused, since serve does
    /// not start without it, and a key nothing needs still goes.
    #[tokio::test]
    async fn under_jwt_the_signing_keys_are_in_the_keys_tab() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[serve]\nauth = \"jwt\"\n\
             [auth]\nsigning_key_envs = [\"NS_TEST_S5J_NOW\", \"NS_TEST_S5J_BEFORE\"]\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        for name in ["NS_TEST_S5J_NOW", "NS_TEST_S5J_SPARE"] {
            let set = route(
                &admin,
                &request(
                    "POST",
                    "/api/secret",
                    Some("the-token"),
                    &serde_json::json!({ "name": name, "value": "v" }).to_string(),
                ),
            )
            .await;
            assert_eq!(set.status, 200, "{}", body_text(&set));
        }
        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&vault.body).expect("json");
        let now = vault_entry(&answered, "NS_TEST_S5J_NOW");
        assert_eq!(
            now["used_for"],
            serde_json::json!(["the current signing key"]),
            "{now}"
        );
        assert_eq!(
            now["referenced_by"][0]["path"], "auth.signing_key_envs",
            "{now}"
        );
        let before = vault_entry(&answered, "NS_TEST_S5J_BEFORE");
        assert_eq!(
            before["used_for"],
            serde_json::json!(["the previous signing key"]),
            "{before}"
        );

        let remove = |name: &str| {
            let admin = admin.clone();
            let body = serde_json::json!({ "name": name }).to_string();
            async move {
                route(
                    &admin,
                    &request("POST", "/api/secret/remove", Some("the-token"), &body),
                )
                .await
            }
        };
        let refused = remove("NS_TEST_S5J_NOW").await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("signing key"),
            "{}",
            body_text(&refused)
        );
        let kept = std::fs::read_to_string(dir.path().join(".env")).expect(".env");
        assert!(kept.contains("NS_TEST_S5J_NOW"), "{kept}");
        let removed = remove("NS_TEST_S5J_SPARE").await;
        assert_eq!(removed.status, 200, "{}", body_text(&removed));
    }

    /// S5l: posts `body` to `path` with the token.
    async fn post(admin: &Arc<Admin>, path: &str, body: &str) -> Response {
        route(admin, &request("POST", path, Some("the-token"), body)).await
    }

    fn config_of(dir: &Path) -> String {
        std::fs::read_to_string(dir.join("config.toml")).expect("config.toml")
    }

    /// S5l: two listed bots on a local provider.
    fn bots_config(dir: &Path) {
        std::fs::write(
            dir.join("config.toml"),
            "# the house\n[llm]\nprovider = \"ollama\"\n\n\
             [[bots]]\nid = \"sales\"\npersona_text = \"We sell.\"\n\n\
             [[bots]]\nid = \"returns\"\nmodules = []\n",
        )
        .expect("the config");
    }

    /// S5l: a new bot is a `[[bots]]` entry; an id already taken, ignoring case, is refused and
    /// nothing is written.
    #[tokio::test]
    async fn a_new_bot_is_a_bots_entry_and_a_taken_id_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let added = post(&admin, "/api/bot", r#"{"id":"support"}"#).await;
        assert_eq!(added.status, 200, "{}", body_text(&added));
        let cfg = AppConfig::parse(&config_of(dir.path())).expect("loads");
        let ids: Vec<&str> = cfg.bots.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["sales", "returns", "support"]);
        let before = config_of(dir.path());
        let taken = post(&admin, "/api/bot", r#"{"id":"Sales"}"#).await;
        assert_eq!(taken.status, 400);
        assert!(body_text(&taken).contains("taken"), "{}", body_text(&taken));
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5l: an id that could not be a file name is refused before anything is written.
    #[tokio::test]
    async fn a_bot_id_that_is_not_a_file_name_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        for bad in ["", "../escape", "a/b", "with space", "dotted.name"] {
            let body = serde_json::json!({ "id": bad }).to_string();
            let refused = post(&admin, "/api/bot", &body).await;
            assert_eq!(refused.status, 400, "{bad:?}");
        }
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5l: the first bot takes `[whatsapp] phone_number_id` in the same write, so the listed set
    /// still answers the number.
    #[tokio::test]
    async fn the_first_bot_takes_the_whatsapp_number_in_the_same_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[whatsapp]\nphone_number_id = \"1111\"\n\
             access_token_env = \"WA_TOKEN\"\napp_secret_env = \"WA_SECRET\"\n\
             ",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let added = post(&admin, "/api/bot", r#"{"id":"sales"}"#).await;
        assert_eq!(added.status, 200, "{}", body_text(&added));
        let text = config_of(dir.path());
        let cfg = AppConfig::parse(&text).expect("loads");
        assert_eq!(cfg.bots[0].whatsapp_numbers, ["1111"], "{text}");
        assert!(
            cfg.whatsapp
                .as_ref()
                .is_some_and(|w| w.phone_number_id.is_empty()),
            "{text}"
        );
        crate::bots::load_bots(&text, dir.path()).expect("the set loads");
    }

    /// S5l: adding the first bot says what the one bot `local` leaves behind: its learned rules,
    /// its ledger and, unless the new bot is `local`, its conversations.
    #[tokio::test]
    async fn adding_the_first_bot_says_what_it_leaves_behind() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let added = post(&admin, "/api/bot", r#"{"id":"sales"}"#).await;
        assert_eq!(added.status, 200, "{}", body_text(&added));
        let said = serde_json::from_slice::<serde_json::Value>(&added.body).expect("json")
            ["leaves_behind"]
            .to_string();
        assert!(said.contains("learned.toml"), "{said}");
        assert!(said.contains("learned.sales.toml"), "{said}");
        assert!(said.contains("local/"), "{said}");
        let second = post(&admin, "/api/bot", r#"{"id":"returns"}"#).await;
        let second: serde_json::Value = serde_json::from_slice(&second.body).expect("json");
        assert!(second["leaves_behind"].is_null(), "{second}");
    }

    /// S5l: a bot field saves into that bot's entry; a config.toml field is refused there, and a
    /// bot key is refused without a bot.
    #[tokio::test]
    async fn a_bot_field_saves_into_its_entry_and_a_config_field_is_refused_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let saved = post(
            &admin,
            "/api/settings",
            r#"{"bot":"returns","values":{"persona_text":"We take things back."}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let cfg = AppConfig::parse(&config_of(dir.path())).expect("loads");
        assert_eq!(
            cfg.bots[1].persona_text.as_deref(),
            Some("We take things back.")
        );
        assert_eq!(cfg.bots[0].persona_text.as_deref(), Some("We sell."));
        let before = config_of(dir.path());
        let refused = post(
            &admin,
            "/api/settings",
            r#"{"bot":"returns","values":{"llm.provider":"groq"}}"#,
        )
        .await;
        assert_eq!(refused.status, 400);
        let refused = post(&admin, "/api/settings", r#"{"values":{"model":"m"}}"#).await;
        assert_eq!(refused.status, 400);
        let unknown = post(
            &admin,
            "/api/settings",
            r#"{"bot":"nobody","values":{"model":"m"}}"#,
        )
        .await;
        assert_eq!(unknown.status, 400);
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5l: a bot save that would not load is refused and changes nothing.
    #[tokio::test]
    async fn a_bot_save_that_would_not_load_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        let refused = post(
            &admin,
            "/api/settings",
            r#"{"bot":"sales","values":{"flow":"no_such_flow"}}"#,
        )
        .await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("no_such_flow"),
            "{}",
            body_text(&refused)
        );
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5l: a bot's `modules` keeps three states: `[]` is written (no modules), `null` removes the
    /// key (config.toml's list).
    #[tokio::test]
    async fn a_bot_s_empty_module_list_is_written_and_null_removes_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let saved = post(
            &admin,
            "/api/settings",
            r#"{"bot":"sales","values":{"modules":[]}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let cfg = AppConfig::parse(&config_of(dir.path())).expect("loads");
        assert_eq!(cfg.bots[0].modules, Some(Vec::new()));
        let cleared = post(
            &admin,
            "/api/settings",
            r#"{"bot":"returns","values":{"modules":null}}"#,
        )
        .await;
        assert_eq!(cleared.status, 200, "{}", body_text(&cleared));
        let cfg = AppConfig::parse(&config_of(dir.path())).expect("loads");
        assert_eq!(cfg.bots[1].modules, None);
        assert_eq!(
            cfg.bots[0].modules,
            Some(Vec::new()),
            "the other bot kept its []"
        );
    }

    /// S5l: a bot can be given its own model, and the bot's engine resolves it.
    #[tokio::test]
    async fn a_bot_can_be_given_its_own_model() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let saved = post(
            &admin,
            "/api/settings",
            r#"{"bot":"sales","values":{"model":"qwen2.5:7b"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let text = config_of(dir.path());
        let bots = crate::bots::load_bots(&text, dir.path()).expect("loads");
        let model = |i: usize| {
            bots[i]
                .app
                .llm
                .role(crate::config::Role::Emitter)
                .expect("resolves")
                .model
        };
        assert_eq!(model(0), "qwen2.5:7b");
        assert_ne!(model(1), "qwen2.5:7b", "the other bot keeps config.toml's");
    }

    /// S5l: a bot's persona, modules and flow are file names; one holding `..` is refused at the
    /// save and config.toml is left as it was.
    #[tokio::test]
    async fn a_bot_reference_that_would_leave_the_directory_is_refused_at_the_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        for body in [
            r#"{"bot":"sales","values":{"persona":"../../../secrets"}}"#,
            r#"{"bot":"sales","values":{"modules":["ok","../escape"]}}"#,
            r#"{"bot":"sales","values":{"flow":"../elsewhere"}}"#,
            r#"{"bot":"sales","values":{"rest_flow":"../elsewhere"}}"#,
        ] {
            let refused = post(&admin, "/api/settings", body).await;
            assert_eq!(refused.status, 400, "{body}");
        }
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5l (owner, 7 Dec): renaming a bot changes only its name: the entry's `name`, nothing
    /// else, and no file.
    #[tokio::test]
    async fn renaming_a_bot_changes_only_its_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        std::fs::create_dir_all(dir.path().join("bots").join("sales").join("flows"))
            .expect("its folder");
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        let saved = post(
            &admin,
            "/api/settings",
            r#"{"bot":"sales","values":{"name":"Sales desk"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let after = config_of(dir.path());
        assert_eq!(
            after,
            before.replace(
                "persona_text = \"We sell.\"\n",
                "persona_text = \"We sell.\"\nname = \"Sales desk\"\n"
            )
        );
        let cfg = AppConfig::parse(&after).expect("loads");
        assert_eq!(cfg.bots[0].id, "sales");
        assert!(dir.path().join("bots").join("sales").join("flows").is_dir());
        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let state: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        assert_eq!(state["bots"][0]["id"], "sales");
        assert_eq!(state["bots"][0]["name"], "Sales desk");
    }

    /// S5l: a name is a label of at most 64 characters with no control characters.
    #[tokio::test]
    async fn a_name_too_long_or_with_a_control_character_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        for name in [
            "x".repeat(65),
            "two\nlines".to_string(),
            "tab\there".to_string(),
        ] {
            let body =
                serde_json::json!({ "bot": "sales", "values": { "name": name } }).to_string();
            let refused = post(&admin, "/api/settings", &body).await;
            assert_eq!(refused.status, 400, "{name:?}");
        }
        assert_eq!(config_of(dir.path()), before);
        let fits = serde_json::json!({ "bot": "sales", "values": { "name": "é".repeat(64) } });
        let saved = post(&admin, "/api/settings", &fits.to_string()).await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
    }

    /// S5m: removing a bot deletes its entry alone; its learned file, ledger, own folder and
    /// conversations stay, and the reply lists them.
    #[tokio::test]
    async fn removing_a_bot_leaves_its_files_and_says_which() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        std::fs::write(dir.path().join("learned.returns.toml"), "").expect("learned");
        std::fs::create_dir_all(dir.path().join("bots").join("returns").join("flows"))
            .expect("its folder");
        let admin = admin(dir.path());
        let removed = post(&admin, "/api/bot/remove", r#"{"id":"returns"}"#).await;
        assert_eq!(removed.status, 200, "{}", body_text(&removed));
        let cfg = AppConfig::parse(&config_of(dir.path())).expect("loads");
        let ids: Vec<&str> = cfg.bots.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["sales"]);
        assert!(dir.path().join("learned.returns.toml").is_file());
        assert!(dir.path().join("bots").join("returns").is_dir());
        let said = body_text(&removed);
        assert!(said.contains("learned.returns.toml"), "{said}");
        assert!(said.contains("bots/returns/"), "{said}");
        assert!(said.contains("returns/"), "{said}");
    }

    /// S5 review: the reply also names the settings that left with the entry, which adding the id
    /// again does not bring back, and only those.
    #[tokio::test]
    async fn removing_a_bot_says_which_settings_go_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n\n[[bots]]\nid = \"sales\"\n\n\
             [[bots]]\nid = \"returns\"\nname = \"Returns desk\"\nmodules = []\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let removed = post(&admin, "/api/bot/remove", r#"{"id":"returns"}"#).await;
        assert_eq!(removed.status, 200, "{}", body_text(&removed));
        let reply: serde_json::Value = serde_json::from_slice(&removed.body).expect("JSON");
        assert_eq!(
            reply["settings_gone"],
            serde_json::json!(["name", "modules"])
        );
        let bare = post(&admin, "/api/bot/remove", r#"{"id":"sales"}"#).await;
        let reply: serde_json::Value = serde_json::from_slice(&bare.body).expect("JSON");
        assert_eq!(
            reply["settings_gone"],
            serde_json::json!([]),
            "an id alone loses nothing"
        );
    }

    /// S5m: the last bot may go: the process is the one bot `local` again, and its one WhatsApp
    /// number goes back to `[whatsapp] phone_number_id`.
    #[tokio::test]
    async fn removing_the_last_bot_gives_the_number_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[whatsapp]\naccess_token_env = \"WA_TOKEN\"\n\
             app_secret_env = \"WA_SECRET\"\n\n\
             [[bots]]\nid = \"sales\"\nwhatsapp_numbers = [\"1111\"]\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let removed = post(&admin, "/api/bot/remove", r#"{"id":"sales"}"#).await;
        assert_eq!(removed.status, 200, "{}", body_text(&removed));
        let text = config_of(dir.path());
        let cfg = AppConfig::parse(&text).expect("loads");
        assert!(cfg.bots.is_empty(), "{text}");
        assert_eq!(
            cfg.whatsapp.expect("[whatsapp]").phone_number_id,
            "1111",
            "{text}"
        );
        let bots = crate::bots::load_bots(&text, dir.path()).expect("the one bot loads");
        assert_eq!(bots[0].id, crate::DEFAULT_BOT);
    }

    /// S5m: a remove that would leave `[whatsapp]` answering no number is refused, and nothing
    /// changes.
    #[tokio::test]
    async fn a_remove_that_leaves_whatsapp_unanswered_is_refused_and_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[whatsapp]\naccess_token_env = \"WA_TOKEN\"\n\
             app_secret_env = \"WA_SECRET\"\n\n\
             [[bots]]\nid = \"sales\"\nwhatsapp_numbers = [\"1111\"]\n\n\
             [[bots]]\nid = \"web_only\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        let refused = post(&admin, "/api/bot/remove", r#"{"id":"sales"}"#).await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("whatsapp"),
            "{}",
            body_text(&refused)
        );
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5 review 2: the last bot answering two or more WhatsApp numbers cannot go, since
    /// `[whatsapp] phone_number_id` holds one; the refusal says how many, and nothing changes.
    #[tokio::test]
    async fn the_last_bot_with_two_numbers_cannot_be_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[whatsapp]\naccess_token_env = \"WA_TOKEN\"\n\
             app_secret_env = \"WA_SECRET\"\n\n\
             [[bots]]\nid = \"sales\"\nwhatsapp_numbers = [\"1111\", \"2222\"]\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        let refused = post(&admin, "/api/bot/remove", r#"{"id":"sales"}"#).await;
        assert_eq!(refused.status, 400);
        let said = body_text(&refused);
        assert!(said.contains("2 WhatsApp numbers"), "{said}");
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5 review 2: a default written between a first save's look and its lock (from the Bot
    /// tab, or by another first save) is kept: `make_default` reads it again under the lock.
    #[test]
    fn a_default_set_since_the_first_save_looked_is_kept() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[[bots]]\nid = \"sales\"\nflow = \"from_the_bot_tab\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        assert_eq!(
            admin.make_default("sales", "first_saved"),
            Ok(Defaulted::Kept("from_the_bot_tab".to_string()))
        );
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5 review 2: an id written into config.toml by hand that is no usable name (`../x`) is
    /// never joined into a path by the row and removal helpers, even where the folder it would
    /// reach exists.
    #[test]
    fn an_unusable_hand_written_id_never_becomes_a_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("x")).expect("the folder it would reach");
        let config = AppConfig::default();
        let left = left_by_bot(dir.path(), &config, "../x");
        assert_eq!(left.len(), 1, "only the conversations line: {left:?}");
        assert!(left[0].starts_with("its conversations"), "{left:?}");
        assert_eq!(flow_warning(dir.path(), &config, "../x"), None);
        assert_eq!(flows_without_default(dir.path(), &config, "../x"), 0);
    }

    /// S5m: a bot no entry lists cannot be removed; nothing changes.
    #[tokio::test]
    async fn an_unknown_bot_cannot_be_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        let refused = post(&admin, "/api/bot/remove", r#"{"id":"nobody"}"#).await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("nobody"),
            "{}",
            body_text(&refused)
        );
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5n: the state's bot rows.
    async fn rows(admin: &Arc<Admin>) -> serde_json::Value {
        let state = route(admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let state: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        state
    }

    /// S5n: a row carries every bot key as written, null for one left out, `[]` as `[]`.
    #[tokio::test]
    async fn a_bot_s_row_carries_every_key_as_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let state = rows(&admin).await;
        let sales = &state["bots"][0]["values"];
        assert_eq!(sales["persona_text"], "We sell.");
        assert_eq!(sales["model"], serde_json::Value::Null);
        assert_eq!(state["bots"][1]["values"]["modules"], serde_json::json!([]));
        let keys: Vec<&String> = sales.as_object().expect("an object").keys().collect();
        // Owner, 9 Dec: 10 with the Telegram plan's telegram_token_env.
        assert_eq!(keys.len(), 10, "{keys:?}");
    }

    /// S5n: posting a row's values back as they came leaves config.toml byte for byte.
    #[tokio::test]
    async fn posting_a_row_s_values_back_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        let state = rows(&admin).await;
        for row in state["bots"].as_array().expect("rows") {
            let body = serde_json::json!({ "bot": row["id"], "values": row["values"] }).to_string();
            let saved = post(&admin, "/api/settings", &body).await;
            assert_eq!(saved.status, 200, "{}", body_text(&saved));
        }
        assert_eq!(config_of(dir.path()), before);
    }

    /// S5n: saving one section of a bot keeps the bot's other keys.
    #[tokio::test]
    async fn saving_one_bot_section_keeps_the_bot_s_other_keys() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let saved = post(
            &admin,
            "/api/settings",
            r#"{"bot":"returns","values":{"model":"m2"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let state = rows(&admin).await;
        let returns = &state["bots"][1]["values"];
        assert_eq!(returns["model"], "m2");
        assert_eq!(returns["modules"], serde_json::json!([]), "{returns}");
    }

    /// S5n: a bot the loader refuses says so on its own row; the other row does not.
    #[tokio::test]
    async fn a_bot_the_loader_refuses_says_so_on_its_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[[bots]]\nid = \"sales\"\n\
             [[bots]]\nid = \"returns\"\nflow = \"missing_flow\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let state = rows(&admin).await;
        let problem = state["bots"][1]["problem"].as_str().expect("a problem");
        assert!(problem.contains("missing_flow"), "{problem}");
        assert!(state["bots"][0]["problem"].is_null(), "{state}");
    }

    /// S5n: a row shows the model the bot runs: its own, or config.toml's.
    #[tokio::test]
    async fn a_bot_s_row_shows_the_model_it_runs() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n[llm.emitter]\nmodel = \"house\"\n\
             [[bots]]\nid = \"sales\"\nmodel = \"own\"\n[[bots]]\nid = \"returns\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let state = rows(&admin).await;
        assert_eq!(state["bots"][0]["model"], "own");
        assert_eq!(state["bots"][1]["model"], "house");
    }

    /// S5n: under `shared`, two web bots are warned about (serve refuses them); one web bot
    /// beside a WhatsApp-only one is not.
    #[tokio::test]
    async fn two_web_bots_under_shared_are_warned_about_and_one_is_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let state = rows(&admin).await;
        let said = state["botsWarning"].as_str().expect("a warning");
        assert!(said.contains("sales") && said.contains("returns"), "{said}");
        let saved = post(
            &admin,
            "/api/settings",
            r#"{"bot":"returns","values":{"web":false}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let state = rows(&admin).await;
        assert!(state["botsWarning"].is_null(), "{state}");
        assert_eq!(state["bots"][1]["reach"], serde_json::json!([]));
    }

    /// S5o (owner, 7 Dec): a bot with flows in its folder and no default is warned about on the
    /// flow list and its row; never refused: config.toml still loads.
    #[tokio::test]
    async fn a_bot_with_flows_and_no_default_is_warned_about_not_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let own = crate::bots::bot_flow_root(dir.path(), "sales");
        for id in ["a", "b"] {
            crate::flowlib::put(
                &own,
                &serde_json::from_str(&flow_body(id, 1)).expect("flow"),
            )
            .expect("put by hand");
        }
        let admin = admin(dir.path());
        let listed = route(
            &admin,
            &request("GET", "/api/flows?bot=sales", Some("the-token"), ""),
        )
        .await;
        let listed: serde_json::Value = serde_json::from_slice(&listed.body).expect("json");
        let said = listed["warning"].as_str().expect("a warning");
        assert!(said.contains("2 flows and no default"), "{said}");
        let state = rows(&admin).await;
        assert_eq!(state["bots"][0]["flows_without_default"], 2);
        assert!(state["bots"][0]["flow_warning"].is_string(), "{state}");
        assert!(state["bots"][1]["flow_warning"].is_null(), "{state}");
        crate::bots::load_bots(&config_of(dir.path()), dir.path()).expect("still loads");
    }

    /// S5o (owner's answer c): a switched-off default is warned about, and a switched-off flow
    /// saved first into an empty folder is never made the default.
    #[tokio::test]
    async fn a_switched_off_default_is_warned_about_and_never_made_default() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let mut off: serde_json::Value =
            serde_json::from_str(&flow_body("quiet", 1)).expect("flow");
        off["disabled"] = serde_json::json!(true);
        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/flows/quiet?bot=sales",
                Some("the-token"),
                &off.to_string(),
            ),
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let cfg = AppConfig::parse(&config_of(dir.path())).expect("loads");
        assert_eq!(cfg.bots[0].flow, None, "not made the default");
        // Named by hand, it is warned about and the bot still starts, on no flow.
        let named = post(
            &admin,
            "/api/settings",
            r#"{"bot":"sales","values":{"flow":"quiet"}}"#,
        )
        .await;
        assert_eq!(named.status, 200, "{}", body_text(&named));
        let state = rows(&admin).await;
        let said = state["bots"][0]["flow_warning"]
            .as_str()
            .expect("a warning");
        assert!(said.contains("switched off"), "{said}");
        let bots = crate::bots::load_bots(&config_of(dir.path()), dir.path()).expect("loads");
        assert!(bots[0].app.resolved_flow.is_none());
    }

    /// S5p. The settings page edits bots: it lists `state.bots`, adds and removes them, renames
    /// one by its name, and a bot's module list can go back to config.toml's (null).
    #[test]
    fn the_settings_script_edits_bots() {
        for held in [
            "state.bots",
            r#"api("/api/bot", { id })"#,
            r#""/api/bot/remove""#,
            "values: { name }",
            "!own.checked ? null",
            "bot: chosenBot",
        ] {
            assert!(SETTINGS_JS.contains(held), "settings.js lacks {held}");
        }
    }

    /// S5r. No text the page is served says tenant or company: the shell and its three assets.
    #[tokio::test]
    async fn no_page_text_says_tenant_or_company() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let mut texts = vec![("the shell".to_string(), SHELL.to_lowercase())];
        for (name, _, _) in ASSETS {
            let served = route(&admin, &request("GET", &format!("/ui/{name}"), None, "")).await;
            assert_eq!(served.status, 200, "{name}");
            texts.push((
                name.to_string(),
                String::from_utf8(served.body)
                    .expect("UTF-8")
                    .to_lowercase(),
            ));
        }
        for (name, text) in texts {
            for word in ["tenant", "compan"] {
                assert!(!text.contains(word), "{name} says {word}");
            }
        }
    }

    /// Page plan P7 (3k). The conversations' script sets a customer's words as text only: it
    /// writes no markup, by any of the ways a script can.
    #[test]
    fn the_conversations_script_uses_no_inner_html() {
        for markup in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "createContextualFragment",
        ] {
            assert!(
                !CONVERSATIONS_JS.contains(markup),
                "conversations.js uses {markup}"
            );
        }
        assert!(CONVERSATIONS_JS.contains("textContent"), "it sets text");
    }

    /// Page plan P8 (3k). The customers' script sets what a customer said and the facts kept
    /// about them as text only: it writes no markup, by any of the ways a script can.
    #[test]
    fn the_customers_script_uses_no_inner_html() {
        for markup in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "createContextualFragment",
        ] {
            assert!(!CUSTOMERS_JS.contains(markup), "customers.js uses {markup}");
        }
        assert!(CUSTOMERS_JS.contains("textContent"), "it sets text");
    }

    /// S5i. The settings page writes config.toml only: it reads no bot from the address or
    /// the state, sends none with a save, and offers no bot to add or switch to.
    #[test]
    fn the_settings_script_reads_no_company() {
        for gone in [
            r#"get("company")"#,
            "company:",
            "state.companies",
            "state.summaries",
            "state.company",
            "/api/company",
            "switchCompany",
            "tenants/",
        ] {
            assert!(
                !SETTINGS_JS.contains(gone),
                "settings.js still holds {gone}"
            );
        }
        assert!(
            SETTINGS_JS.contains(r#"api("/api/settings", { values })"#),
            "a save sends its values alone"
        );
    }

    /// S5e. The shell offers "Shared library" beside the bots and picks none by itself, and
    /// neither the shell nor the served editor asks for a bot any more.
    #[tokio::test]
    async fn the_shell_and_the_editor_ask_for_a_bot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let editor = route(&admin, &request("GET", "/ui/flows.js", None, "")).await;
        assert_eq!(editor.status, 200);
        let editor = String::from_utf8(editor.body).expect("UTF-8");
        assert!(
            SHELL.contains("Shared library"),
            "the shared library is a choice"
        );
        for (name, text) in [("the shell", SHELL), ("flows.js", editor.as_str())] {
            for gone in [
                "?company=",
                "'company='",
                r#"get("company")"#,
                "get('company')",
                "state.companies",
                "switchCompany",
            ] {
                assert!(!text.contains(gone), "{name} still holds {gone}");
            }
        }
    }

    #[tokio::test]
    async fn a_save_writes_the_named_key_and_keeps_the_rest_of_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "# chosen for a reason\n[llm]\nprovider = \"ollama\"\n\n[serve]\nlisten = \"127.0.0.1:7375\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());

        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{"llm.provider":"mistral"}}"#,
            ),
        )
        .await;
        assert_eq!(saved.status, 200);

        let text = std::fs::read_to_string(dir.path().join("config.toml")).expect("reads");
        assert!(text.contains("provider = \"mistral\""), "{text}");
        assert!(text.contains("# chosen for a reason"), "{text}");
        assert!(text.contains("listen = \"127.0.0.1:7375\""), "{text}");
    }

    /// The allowlist is the schema. A caller naming a key nobody drew a
    /// control for is refused rather than obliged.
    #[tokio::test]
    async fn a_key_the_page_does_not_own_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{"store.path_of_my_choosing":"/etc/passwd"}}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        assert!(
            !dir.path().join("config.toml").exists(),
            "nothing was written"
        );
    }

    /// The gate, through the API: a value that would stop the process from
    /// starting is refused, and the file on disk is untouched.
    #[tokio::test]
    async fn a_save_that_would_not_load_changes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let before = "[serve]\nmax_connections = 8\n";
        std::fs::write(dir.path().join("config.toml"), before).expect("the config");
        let admin = admin(dir.path());

        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{"serve.max_connections":"lots"}}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).expect("reads"),
            before,
            "the file on disk is what it was"
        );
    }

    /// Chat-elements plan, CE-4: the Bot tab's switch and labels are written where `[chat]` reads
    /// them, and a label over 20 characters is refused by the load gate, leaving the file as it was.
    #[tokio::test]
    async fn the_chat_switch_and_labels_save_and_a_long_label_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]
provider = \"ollama\"
",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let saved = save(
            &admin,
            r#"{"values":{"chat.elements":true,"chat.labels.continue":"Pokračovat"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let text = std::fs::read_to_string(dir.path().join("config.toml")).expect("reads");
        let cfg = crate::config::AppConfig::parse(&text).expect("it loads");
        assert!(cfg.chat.elements, "{text}");
        assert_eq!(cfg.chat.labels.resume, "Pokračovat", "{text}");

        let refused = save(
            &admin,
            r#"{"values":{"chat.labels.cancel":"Cancel this whole thing"}}"#,
        )
        .await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("[chat.labels] cancel"),
            "{}",
            body_text(&refused)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).expect("reads"),
            text,
            "the file on disk is what it was"
        );
    }

    /// S3, S5h: config.toml with `[[bots]]` saves; the bots are kept, and a save that breaks one
    /// is refused.
    #[tokio::test]
    async fn admin_saves_config_with_bots() {
        let dir = tempfile::tempdir().expect("tempdir");
        let before = "[serve]\nmax_connections = 8\n\n[[bots]]\nid = \"sales\"\n\
                      persona_text = \"We sell.\"\n\n[[bots]]\nid = \"returns\"\n";
        std::fs::write(dir.path().join("config.toml"), before).expect("the config");
        let admin = admin(dir.path());

        let saved = save(&admin, r#"{"values":{"serve.max_connections":"9"}}"#).await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let text = std::fs::read_to_string(dir.path().join("config.toml")).expect("reads");
        let cfg = crate::config::AppConfig::parse(&text).expect("it loads");
        assert_eq!(cfg.serve.max_connections, 9, "{text}");
        let ids: Vec<&str> = cfg.bots.iter().map(|b| b.id.as_str()).collect();
        assert_eq!(ids, ["sales", "returns"], "{text}");

        // A config whose bots do not load is refused at the save, and the file is untouched.
        let broken = format!("{text}\n[[bots]]\nid = \"SALES\"\n");
        std::fs::write(dir.path().join("config.toml"), &broken).expect("the config");
        let refused = save(&admin, r#"{"values":{"serve.max_connections":"10"}}"#).await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("SALES"),
            "{}",
            body_text(&refused)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).expect("reads"),
            broken
        );
    }

    async fn save(admin: &Arc<Admin>, body: &str) -> Response {
        route(
            admin,
            &request("POST", "/api/settings", Some("the-token"), body),
        )
        .await
    }

    fn body_text(response: &Response) -> String {
        String::from_utf8_lossy(&response.body).into_owned()
    }

    /// An unknown provider is a string, so it parses — and startup refuses
    /// it. The gate is startup's, not the parser's.
    #[tokio::test]
    async fn a_provider_startup_does_not_know_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let before = "[llm]\nprovider = \"ollama\"\n";
        std::fs::write(dir.path().join("config.toml"), before).expect("the config");
        let admin = admin(dir.path());

        let refused = save(&admin, r#"{"values":{"llm.provider":"nosuchprovider"}}"#).await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("is unknown"),
            "{}",
            body_text(&refused)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).expect("reads"),
            before,
            "the file on disk is what it was"
        );
    }

    /// A preset with no default model resolves only once a model is named,
    /// and naming it in the same save is enough.
    #[tokio::test]
    async fn a_provider_without_a_default_model_needs_one_in_the_same_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());

        let refused = save(&admin, r#"{"values":{"llm.provider":"groq"}}"#).await;
        assert_eq!(refused.status, 400);
        assert!(
            body_text(&refused).contains("model is not set"),
            "{}",
            body_text(&refused)
        );
        assert!(
            !dir.path().join("config.toml").exists(),
            "nothing was written"
        );

        let saved = save(
            &admin,
            r#"{"values":{"llm.provider":"groq","llm.emitter.model":"llama-4-scout"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
    }

    /// The rule the whole module exists to keep: what the page is told
    /// about a secret can be rendered anywhere.
    #[tokio::test]
    async fn no_secret_value_is_ever_in_what_the_page_receives() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\napi_key_env = \"NS_TEST_ADMIN_STATE_KEY\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());

        let set = route(
            &admin,
            &request(
                "POST",
                "/api/secret",
                Some("the-token"),
                r#"{"name":"NS_TEST_ADMIN_STATE_KEY","value":"sk-do-not-echo-me"}"#,
            ),
        )
        .await;
        assert_eq!(set.status, 200);
        assert!(!String::from_utf8_lossy(&set.body).contains("sk-do-not-echo-me"));

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let body = String::from_utf8_lossy(&state.body);
        assert!(
            !body.contains("sk-do-not-echo-me"),
            "a secret reached the page: {body}"
        );
        // It is reported as set, which is the whole of what the page needs.
        assert!(body.contains("NS_TEST_ADMIN_STATE_KEY"), "{body}");
        assert!(body.contains("\"set\":true"), "{body}");

        // T1.3 / H2: the vault is a second way to ask the same question,
        // and the rule has to hold on it too or the feature undid the test.
        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        let body = String::from_utf8_lossy(&vault.body);
        assert!(
            !body.contains("sk-do-not-echo-me"),
            "a secret reached the page through the vault: {body}"
        );
        assert!(body.contains("NS_TEST_ADMIN_STATE_KEY"), "{body}");
        std::env::remove_var("NS_TEST_ADMIN_STATE_KEY");
    }

    /// UI-2, S5h. A Bot tab field saves into config.toml, the one file there is.
    #[tokio::test]
    async fn a_bot_tab_field_saves_to_config_toml() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("personas")).expect("personas");
        std::fs::write(
            dir.path().join("personas").join("house.md"),
            "The house bot.",
        )
        .expect("a persona");
        let admin = admin(dir.path());
        // library.persona is only ever the bot's (no process twin), so
        // this is the bot-owned field landing in config.toml.
        let alone = save(&admin, r#"{"values":{"library.persona":"house"}}"#).await;
        assert_eq!(alone.status, 200, "{}", body_text(&alone));
        let config = std::fs::read_to_string(dir.path().join("config.toml")).expect("config");
        assert!(config.contains("house"), "{config}");
    }

    /// S5d: flows in a bot's folder never stop startup (owner, 7 Dec). A bot with two of them,
    /// neither named, saves its settings, and config.toml still loads.
    #[tokio::test]
    async fn a_bot_with_two_flows_in_its_folder_saves_and_still_loads() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\n[llm.emitter]\nmodel = \"house/model\"\n\
             [[bots]]\nid = \"acme\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        for id in ["orders", "returns"] {
            let saved = route(
                &admin,
                &request(
                    "POST",
                    &format!("/api/flows/{id}?bot=acme"),
                    Some("the-token"),
                    &flow_body(id, 1),
                ),
            )
            .await;
            assert_eq!(
                saved.status,
                200,
                "{}",
                String::from_utf8_lossy(&saved.body)
            );
        }

        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{"llm.emitter.model":"theirs/model"}}"#,
            ),
        )
        .await;
        assert_eq!(
            saved.status,
            200,
            "{}",
            String::from_utf8_lossy(&saved.body)
        );
        let text = std::fs::read_to_string(dir.path().join("config.toml")).expect("config.toml");
        assert!(text.contains("theirs/model"), "{text}");

        // The folder does not stop startup: the saved file loads.
        crate::bots::load_bots(&text, dir.path()).expect("loads with two flows in the folder");
    }

    /// S5h: a page loaded before S5 sends `{company, values}`; that is refused, not written into
    /// config.toml.
    #[tokio::test]
    async fn a_save_naming_an_unknown_key_is_refused_and_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let before = "[llm]\nprovider = \"ollama\"\n";
        std::fs::write(dir.path().join("config.toml"), before).expect("the config");
        let admin = admin(dir.path());
        let refused = save(
            &admin,
            r#"{"company":"acme","values":{"llm.emitter.model":"theirs/model"}}"#,
        )
        .await;
        assert_eq!(refused.status, 400, "{}", body_text(&refused));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("config.toml")).expect("reads"),
            before
        );
    }

    /// S5g: saves that arrive together each read the file the last one wrote, so neither change
    /// is lost.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_saves_at_once_both_land() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let fields = [
            ("llm.emitter.model", "the/model"),
            ("serve.listen", "127.0.0.1:7999"),
            ("store.path", "both.sqlite"),
            ("memory.window_turns", "9"),
        ];
        let saves: Vec<_> = fields
            .iter()
            .map(|(path, value)| {
                let admin = admin.clone();
                let body = serde_json::json!({ "values": { *path: value } }).to_string();
                tokio::spawn(async move {
                    route(
                        &admin,
                        &request("POST", "/api/settings", Some("the-token"), &body),
                    )
                    .await
                })
            })
            .collect();
        for save in saves {
            let saved = save.await.expect("the save ran");
            assert_eq!(saved.status, 200, "{}", body_text(&saved));
        }
        let text = std::fs::read_to_string(dir.path().join("config.toml")).expect("config.toml");
        for (_, value) in fields {
            assert!(text.contains(value), "{value} was lost: {text}");
        }
    }

    /// C1b: secrets saved at once each read the `.env` the last one wrote, so every key lands.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_secrets_saved_at_once_both_land() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let keys = [
            ("NS_TEST_C1B_FIRST", "one"),
            ("NS_TEST_C1B_SECOND", "two"),
            ("NS_TEST_C1B_THIRD", "three"),
            ("NS_TEST_C1B_FOURTH", "four"),
        ];
        let saves: Vec<_> = keys
            .iter()
            .map(|(name, value)| {
                let admin = admin.clone();
                let body = serde_json::json!({ "name": name, "value": value }).to_string();
                tokio::spawn(async move { post(&admin, "/api/secret", &body).await })
            })
            .collect();
        for save in saves {
            let saved = save.await.expect("the save ran");
            assert_eq!(saved.status, 200, "{}", body_text(&saved));
        }
        let text = std::fs::read_to_string(dir.path().join(".env")).expect(".env");
        for (name, value) in keys {
            assert!(
                text.contains(&format!("{name}=\"{value}\"")),
                "{name} was lost: {text}"
            );
        }
    }

    /// T3.4 / H4, through the routes: a persona two bots name comes
    /// back carrying both, so the page can say so before the save.
    #[tokio::test]
    async fn a_shared_persona_reports_every_bot_it_reaches() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n\
             [[bots]]\nid = \"acme\"\npersona = \"support-brief\"\n\
             [[bots]]\nid = \"beta\"\npersona = \"support-brief\"\npersona_text = \"ours\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());

        let created = route(
            &admin,
            &request(
                "POST",
                "/api/library",
                Some("the-token"),
                r#"{"kind":"persona","name":"support-brief","text":"Be brief."}"#,
            ),
        )
        .await;
        assert_eq!(created.status, 200);

        let listed = route(
            &admin,
            &request("GET", "/api/library", Some("the-token"), ""),
        )
        .await;
        let answered: serde_json::Value = serde_json::from_slice(&listed.body).expect("json");
        let entry = &answered["entries"][0];
        assert_eq!(entry["name"], "support-brief");
        assert_eq!(entry["used_by"], serde_json::json!(["acme", "beta"]));
        // beta writes its own, so the shared text never reaches it.
        assert_eq!(entry["overridden_by"], serde_json::json!(["beta"]));
    }

    /// The one field on this page whose accepted key can still carry a
    /// path. The loader refuses it too; this is so the operator hears about
    /// it at the save rather than at the next start.
    #[tokio::test]
    async fn a_library_reference_that_would_leave_the_directory_is_refused_at_the_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());

        for body in [
            r#"{"values":{"library.persona":"../../../secrets"}}"#,
            r#"{"values":{"library.modules":["ok","../escape"]}}"#,
        ] {
            let refused = route(
                &admin,
                &request("POST", "/api/settings", Some("the-token"), body),
            )
            .await;
            assert_eq!(refused.status, 400, "{body}");
        }
        let text = std::fs::read_to_string(dir.path().join("config.toml")).expect("config.toml");
        assert!(!text.contains(".."), "nothing was written: {text}");
    }

    /// A module is checked at the save, where the operator is still looking
    /// at it, rather than at the next start.
    #[tokio::test]
    async fn a_module_that_does_not_parse_is_refused_at_the_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/library",
                Some("the-token"),
                r#"{"kind":"module","name":"orders","text":"not [[[ toml"}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        assert!(!dir.path().join("modules").exists(), "nothing was written");

        // And a name that would leave the directory is refused too.
        let escape = route(
            &admin,
            &request(
                "POST",
                "/api/library",
                Some("the-token"),
                r#"{"kind":"persona","name":"../../escape","text":"x"}"#,
            ),
        )
        .await;
        assert_eq!(escape.status, 400);
    }

    /// T2.4 / H3, S5m. A bot's id starts every session id it has had and names its learned
    /// file; neither follows a change, so the id cannot change — and a caller that looks for a
    /// way is told why, and pointed at the name, rather than given a 404 to guess at.
    #[tokio::test]
    async fn a_bot_s_id_cannot_be_changed_and_the_refusal_says_why() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/bot/rename",
                Some("the-token"),
                r#"{"id":"acme","to":"acme-gmbh"}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        let said = String::from_utf8_lossy(&refused.body);
        assert!(said.contains("session id"), "{said}");
        assert!(said.contains("learned"), "{said}");
        assert!(said.contains("the name field"), "{said}");
        // Not a setting either, so it cannot arrive through a save.
        assert!(schema::field_of(schema::Owner::Bot, "id").is_none());
    }

    /// A key minted before the bot that will use it is still in the
    /// vault, and still absent from the form's own list.
    #[tokio::test]
    async fn a_key_nothing_references_is_in_the_vault_and_not_in_the_form() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        secrets::set(dir.path(), "NS_TEST_ADMIN_EARLY", "minted-early").expect("sets");

        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        let body = String::from_utf8_lossy(&vault.body);
        assert!(body.contains("NS_TEST_ADMIN_EARLY"), "{body}");
        assert!(!body.contains("minted-early"), "a value reached the page");

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let state = String::from_utf8_lossy(&state.body);
        assert!(
            !state.contains("NS_TEST_ADMIN_EARLY"),
            "the form drew a variable nothing names: {state}"
        );
        std::env::remove_var("NS_TEST_ADMIN_EARLY");
    }

    const DATASTORE: &str = r#"
[datastore]
url = "http://127.0.0.1:7700"

[datastore.source]
kind = "prestashop"
url = "https://www.shop.example"
key_env = "NS_TEST_ADMIN_SHOP_KEY"
currency = "CZK"
page_url = "https://www.shop.example"
"#;

    fn vault_entry(answered: &serde_json::Value, name: &str) -> serde_json::Value {
        answered["entries"]
            .as_array()
            .and_then(|entries| entries.iter().find(|e| e["name"] == name))
            .cloned()
            .unwrap_or_else(|| panic!("{name} is in the vault: {answered}"))
    }

    /// UI-4. The survey resolves config.toml's `[datastore]` the way the runtime does, so its keys
    /// are labelled as used.
    #[tokio::test]
    async fn the_datastore_keys_are_labelled_as_used() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            format!("[llm]\nprovider = \"ollama\"\n{DATASTORE}"),
        )
        .expect("the config");
        let admin = admin(dir.path());
        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&vault.body).expect("json");
        let search = vault_entry(&answered, "NS_DATASTORE_KEY");
        assert_eq!(
            search["referenced_by"][0]["path"], "datastore.key_env",
            "{search}"
        );
        let shop = vault_entry(&answered, "NS_TEST_ADMIN_SHOP_KEY");
        assert_eq!(
            shop["referenced_by"][0]["path"], "datastore.source.key_env",
            "{shop}"
        );
    }

    /// UI-4. A half-filled `[datastore]` is refused with the datastore crate's own message, the
    /// one startup would give, and the file is left as it was.
    #[tokio::test]
    async fn a_half_filled_datastore_is_refused_with_the_runtime_s_message() {
        let dir = tempfile::tempdir().expect("tempdir");
        let before = "[llm]\nprovider = \"ollama\"\n";
        std::fs::write(dir.path().join("config.toml"), before).expect("the config");
        let admin = admin(dir.path());

        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{"datastore.url":"http://127.0.0.1:7700"}}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        let said = String::from_utf8_lossy(&refused.body);
        let runtime = nsdatastore::DatastoreConfig::from_text(
            "[datastore]\nurl = \"http://127.0.0.1:7700\"\n",
        )
        .expect_err("half a section does not check")
        .to_string();
        assert!(
            said.contains(&runtime.replace('"', "\\\"")) || said.contains(&runtime),
            "{said} / {runtime}"
        );
        let after = std::fs::read_to_string(dir.path().join("config.toml")).expect("reads");
        assert_eq!(after, before, "nothing written");
    }

    /// UI-4. The whole card in one save: one request, one file written, and what it wrote is a
    /// section the datastore crate accepts; the router flag goes in the same write.
    #[tokio::test]
    async fn a_full_datastore_section_is_saved_in_one_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "# kept\n[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());

        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{
                    "datastore.url":"http://127.0.0.1:7700",
                    "datastore.key_env":"",
                    "datastore.info":true,
                    "datastore.quick_every":"5m",
                    "datastore.source.kind":"prestashop",
                    "datastore.source.url":"https://www.shop.example",
                    "datastore.source.key_env":"NS_TEST_ADMIN_SHOP_KEY",
                    "datastore.source.currency":"CZK",
                    "datastore.source.page_url":"https://www.shop.example",
                    "datastore.source.order_lines":false,
                    "datastore.live_stock.kind":"",
                    "datastore.live_stock.url":"",
                    "datastore.live_stock.key_env":"",
                    "router.enabled":false
                }}"#,
            ),
        )
        .await;
        assert_eq!(
            saved.status,
            200,
            "{}",
            String::from_utf8_lossy(&saved.body)
        );

        let text = std::fs::read_to_string(dir.path().join("config.toml")).expect("reads");
        assert!(text.contains("# kept"), "{text}");
        assert!(
            !text.contains("live_stock"),
            "an empty optional table: {text}"
        );
        let ds = nsdatastore::DatastoreConfig::from_text(&text).expect("the section checks");
        assert_eq!(ds.url, "http://127.0.0.1:7700");
        let cfg = AppConfig::parse(&text).expect("parses");
        assert!(!cfg.router.enabled, "{text}");
    }

    /// UI-4, S5h. The router, pointer and recall save into config.toml, the one file there is.
    #[tokio::test]
    async fn router_pointer_and_recall_save_to_config_toml() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());

        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{
                    "router.enabled":false,
                    "pointer.addr":"127.0.0.1:7373",
                    "pointer.messages":true,
                    "recall.coarse_k":"12"
                }}"#,
            ),
        )
        .await;
        assert_eq!(
            saved.status,
            200,
            "{}",
            String::from_utf8_lossy(&saved.body)
        );
        let base = std::fs::read_to_string(dir.path().join("config.toml")).expect("reads");
        assert!(base.contains("addr = \"127.0.0.1:7373\""), "{base}");
        assert!(base.contains("coarse_k = 12"), "{base}");
    }

    /// The test chat's classifier key is in the Keys data though no config names it (U-D4).
    #[tokio::test]
    async fn the_keys_list_the_test_chat_classifier_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());

        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        assert_eq!(vault.status, 200);
        let answered: serde_json::Value =
            serde_json::from_slice(&vault.body).expect("the vault is json");
        let entries = answered["entries"].as_array().expect("entries");
        let jev = entries
            .iter()
            .find(|e| e["name"] == "OPENROUTER_API_KEY")
            .expect("the classifier key is listed");
        assert_eq!(
            jev["used_for"],
            serde_json::json!(["test chat classifier (Jev)"]),
            "{jev}"
        );
    }

    #[test]
    fn the_secrets_file_is_added_to_gitignore_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(".gitignore");
        std::fs::write(&path, "/target\n").expect("the file");

        keep_secrets_out_of_git(dir.path());
        let text = std::fs::read_to_string(&path).expect("reads");
        assert!(text.contains("/.env"), "{text}");

        keep_secrets_out_of_git(dir.path());
        let again = std::fs::read_to_string(&path).expect("reads");
        assert_eq!(
            again.matches("/.env").count(),
            1,
            "added once, not once per run"
        );
    }

    /// C2b (S1): the standalone page keeps today's behaviour: a key saved through it is set in
    /// its own process too, and the save says that serve applies it when it runs.
    #[tokio::test]
    async fn the_standalone_page_sets_a_saved_key_in_its_own_process() {
        let name = "NS_TEST_C2B_STANDALONE_KEY";
        std::env::remove_var(name);
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let body = format!(r#"{{"name":"{name}","value":"the-value"}}"#);
        let set = route(
            &admin,
            &request("POST", "/api/secret", Some("the-token"), &body),
        )
        .await;
        assert_eq!(set.status, 200, "{}", String::from_utf8_lossy(&set.body));
        let in_process = crate::process_is_set()(name);
        std::env::remove_var(name);
        assert!(
            in_process,
            "the standalone page sets the variable in its process"
        );
        let answer: serde_json::Value = serde_json::from_slice(&set.body).expect("JSON");
        assert_eq!(answer["applied"]["kind"], "saved", "{answer}");
    }

    #[test]
    fn a_directory_that_is_not_a_repository_gets_no_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        keep_secrets_out_of_git(dir.path());
        assert!(!dir.path().join(".gitignore").exists());
    }

    /// C3: a page over `root` whose token is the one kept in `root/.env` (minted there first).
    fn admin_with_kept_token(root: &Path) -> (Arc<Admin>, String) {
        let token = admin_token(root, None).expect("the page's token");
        let admin = Arc::new(Admin {
            root: root.to_path_buf(),
            token: token.clone(),
            saving: Default::default(),
            is_set: Arc::new(|_: &str| false),
            chats: Default::default(),
            hooks: Arc::new(Standalone),
        });
        (admin, token)
    }

    /// C3 (3e): the token is kept in `.env`, so a second start over the same folder has the
    /// first's, and the link stays the same.
    #[tokio::test]
    async fn the_page_s_token_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = bind_in(dir.path(), "127.0.0.1:0".into())
            .await
            .expect("the first start");
        let token = first.token().to_string();
        drop(first);
        let second = bind_in(dir.path(), "127.0.0.1:0".into())
            .await
            .expect("the second start");
        assert_eq!(second.token(), token);
        let kept = secrets::read(&dir.path().join(secrets::SECRETS_FILE));
        assert_eq!(kept.get(ADMIN_TOKEN_VAR), Some(&token));
    }

    /// C3 (3e): an exported token wins over the one `.env` keeps.
    #[tokio::test]
    async fn an_exported_page_token_wins_over_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kept = admin_token(dir.path(), None).expect("minted");
        let bound = bind(
            "127.0.0.1:0",
            dir.path(),
            Some("an-exported-token".to_string()),
        )
        .await
        .expect("binds");
        assert_eq!(bound.token(), "an-exported-token");
        assert_ne!(bound.token(), kept);
    }

    /// C3: the kept token, presented as the page presents it (a bearer header), is accepted.
    #[tokio::test]
    async fn the_kept_token_as_a_bearer_header_is_accepted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (admin, token) = admin_with_kept_token(dir.path());
        let state = route(&admin, &request("GET", "/api/state", Some(&token), "")).await;
        assert_eq!(state.status, 200);
    }

    /// C3: with the kept token, a call with none and one with a wrong token are refused.
    #[tokio::test]
    async fn no_token_and_a_wrong_one_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (admin, token) = admin_with_kept_token(dir.path());
        let none = route(&admin, &request("GET", "/api/state", None, "")).await;
        assert_eq!(none.status, 401);
        // The kept token with its last digit changed: as long, and wrong.
        let last = if token.ends_with('0') { "1" } else { "0" };
        let wrong = format!("{}{last}", &token[..token.len() - 1]);
        let wrong = route(&admin, &request("GET", "/api/state", Some(&wrong), "")).await;
        assert_eq!(wrong.status, 401);
    }

    /// C3 (3e): the right token in a cookie is refused: only the bearer header counts, which a
    /// cross-site page cannot make the browser send.
    #[tokio::test]
    async fn the_right_token_in_a_cookie_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (admin, token) = admin_with_kept_token(dir.path());
        let mut in_a_cookie = request("GET", "/api/state", None, "");
        in_a_cookie.headers.push((
            "cookie".into(),
            format!("token={token}; ns_admin_token={token}; {ADMIN_TOKEN_VAR}={token}"),
        ));
        assert_eq!(route(&admin, &in_a_cookie).await.status, 401);
    }

    /// C3: the page's token is listed in the vault as set, and its value is in neither the
    /// state nor the vault.
    #[tokio::test]
    async fn the_page_s_token_is_never_in_state_or_vault() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (admin, token) = admin_with_kept_token(dir.path());
        let state = route(&admin, &request("GET", "/api/state", Some(&token), "")).await;
        let vault = route(&admin, &request("GET", "/api/vault", Some(&token), "")).await;
        assert_eq!((state.status, vault.status), (200, 200));
        for body in [&state.body, &vault.body] {
            let text = String::from_utf8_lossy(body);
            assert!(!text.contains(&token), "the token reached the page: {text}");
        }
        let vault: serde_json::Value = serde_json::from_slice(&vault.body).expect("JSON");
        assert_eq!(vault_entry(&vault, ADMIN_TOKEN_VAR)["set"], true, "{vault}");
    }

    /// C3: the page neither sets nor removes its own token through the secrets routes, and
    /// `.env` keeps it.
    #[tokio::test]
    async fn the_page_neither_sets_nor_removes_its_own_token() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (admin, token) = admin_with_kept_token(dir.path());
        let body = format!(r#"{{"name":"{ADMIN_TOKEN_VAR}","value":"chosen-by-the-page"}}"#);
        for path in ["/api/secret", "/api/secret/remove"] {
            let refused = route(&admin, &request("POST", path, Some(&token), &body)).await;
            assert_eq!(refused.status, 400, "{path}");
            assert!(body_text(&refused).contains("own token"), "{path}");
        }
        let kept = secrets::read(&dir.path().join(secrets::SECRETS_FILE));
        assert_eq!(kept.get(ADMIN_TOKEN_VAR), Some(&token));
    }

    /// C4 (3e): printed to a terminal, the start line is the link with the token.
    #[test]
    fn the_start_line_on_a_terminal_is_the_link_with_its_token() {
        let addr: SocketAddr = "127.0.0.1:7777".parse().expect("an address");
        let [link, _] = start_lines(addr, "a-kept-token", true);
        assert_eq!(link, "Settings: http://127.0.0.1:7777/#token=a-kept-token");
    }

    /// C4 (3e): printed anywhere else (a log), the start lines carry the address and not the
    /// token, and name `ns-app admin-link` as where the link is.
    #[test]
    fn the_start_line_off_a_terminal_leaves_the_token_out() {
        let addr: SocketAddr = "127.0.0.1:7777".parse().expect("an address");
        let lines = start_lines(addr, "a-kept-token", false);
        assert_eq!(lines[0], "Settings: http://127.0.0.1:7777/");
        assert!(
            lines.iter().all(|l| !l.contains("a-kept-token")),
            "{lines:?}"
        );
        assert!(lines[1].contains("ns-app admin-link"), "{lines:?}");
    }

    /// Page plan O5: hooks that keep secrets in the file only, as serve's do, and record each
    /// save they are told of. With `is_set` always false, no test touches the environment.
    #[derive(Default)]
    struct FileOnlyHooks {
        saved: std::sync::Mutex<Vec<Saved>>,
    }

    #[async_trait::async_trait]
    impl ControlHooks for FileOnlyHooks {
        async fn after_save(&self, what: Saved) -> Applied {
            self.saved
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(what);
            Applied::Saved
        }

        fn live(&self) -> LiveState {
            LiveState::Standalone
        }

        fn secrets(&self) -> SecretsMode {
            SecretsMode::FileOnly
        }
    }

    fn file_only_admin(root: &Path, hooks: Arc<FileOnlyHooks>) -> Arc<Admin> {
        Arc::new(Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            saving: Default::default(),
            is_set: Arc::new(|_: &str| false),
            chats: Default::default(),
            hooks,
        })
    }

    /// Page plan O5: two listed bots on a provider with a key, Shared's `OPENROUTER_API_KEY`;
    /// `sales` adds `extra` to its entry.
    fn keyed_bots(dir: &Path, extra: &str) {
        std::fs::write(
            dir.join("config.toml"),
            format!(
                "[llm]\nprovider = \"openrouter\"\n\n[[bots]]\nid = \"sales\"\n{extra}\n\
                 [[bots]]\nid = \"returns\"\n"
            ),
        )
        .expect("the config");
    }

    async fn paste(admin: &Arc<Admin>, bot: &str, path: &str, value: &str) -> Response {
        let body = serde_json::json!({ "bot": bot, "path": path, "value": value }).to_string();
        post(admin, "/api/bot/key", &body).await
    }

    fn env_of(dir: &Path) -> std::collections::BTreeMap<String, String> {
        secrets::read(&dir.join(secrets::SECRETS_FILE))
    }

    /// Page plan O5 (3f): a bot's own values of Shared fields are written into its entry, and
    /// read as that bot's only; resetting them with null, one account key standing for the whole
    /// account, leaves config.toml byte for byte as before and says which account keys went.
    #[tokio::test]
    async fn a_bot_s_override_then_reset_leaves_the_entry_as_before() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        let saved = post(
            &admin,
            "/api/settings",
            r#"{"bot":"sales","values":{"memory.window_turns":10,"chat.elements":true,
                "llm.api_key_env":"NS_TEST_O5_SALES"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
        let text = config_of(dir.path());
        let bots = crate::bots::load_bots(&text, dir.path()).expect("loads");
        assert_eq!(bots[0].app.memory.window_turns, 10, "{text}");
        assert!(bots[0].app.chat.elements, "{text}");
        assert_ne!(
            bots[1].app.memory.window_turns, 10,
            "returns keeps Shared's"
        );
        assert!(!bots[1].app.chat.elements, "returns keeps Shared's");

        let reset = post(
            &admin,
            "/api/settings",
            r#"{"bot":"sales","values":{"memory.window_turns":null,"chat.elements":null,
                "llm.provider":null}}"#,
        )
        .await;
        assert_eq!(reset.status, 200, "{}", body_text(&reset));
        let answer: serde_json::Value = serde_json::from_slice(&reset.body).expect("json");
        assert_eq!(
            answer["reset"],
            serde_json::json!(["llm.api_key_env"]),
            "{answer}"
        );
        assert_eq!(config_of(dir.path()), before);
    }

    /// Page plan O5 (3b): a Shared field no bot may set for itself is refused with a bot, saying
    /// it is the process's, and nothing is written.
    #[tokio::test]
    async fn a_shared_only_path_with_a_bot_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        bots_config(dir.path());
        let admin = admin(dir.path());
        let before = config_of(dir.path());
        for body in [
            r#"{"bot":"sales","values":{"store.path":"other.sqlite"}}"#,
            r#"{"bot":"sales","values":{"llm.emitter.model":"m"}}"#,
        ] {
            let refused = post(&admin, "/api/settings", body).await;
            assert_eq!(refused.status, 400, "{body}");
            assert!(
                body_text(&refused).contains("set it under Shared"),
                "{}",
                body_text(&refused)
            );
        }
        assert_eq!(config_of(dir.path()), before);
    }

    /// Page plan O5 (3e): a key pasted into a bot's key field is saved in `.env` as
    /// `NS_BOT_SALES_LLM_KEY`, which the bot's entry then names; the other bot keeps Shared's key.
    #[tokio::test]
    async fn a_pasted_key_becomes_the_bot_s_own_variable() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let admin = file_only_admin(dir.path(), Arc::default());
        let pasted = paste(&admin, "sales", "llm.api_key_env", "sk-o5-first\n").await;
        assert_eq!(pasted.status, 200, "{}", body_text(&pasted));
        let answer: serde_json::Value = serde_json::from_slice(&pasted.body).expect("json");
        assert_eq!(answer["bot"], "sales");
        assert_eq!(answer["path"], "llm.api_key_env");
        assert_eq!(answer["name"], "NS_BOT_SALES_LLM_KEY");
        assert_eq!(
            env_of(dir.path())
                .get("NS_BOT_SALES_LLM_KEY")
                .map(String::as_str),
            Some("sk-o5-first")
        );
        let text = config_of(dir.path());
        let bots = crate::bots::load_bots(&text, dir.path()).expect("loads");
        let key = |i: usize| {
            bots[i]
                .app
                .llm
                .role(crate::config::Role::Emitter)
                .expect("resolves")
                .api_key_env
        };
        assert_eq!(key(0), "NS_BOT_SALES_LLM_KEY", "{text}");
        assert_eq!(key(1), "OPENROUTER_API_KEY", "{text}");
    }

    /// Page plan O5 (Q11): pasting again into a field that holds the variable the page made for
    /// that bot replaces its value; no second variable is made.
    #[tokio::test]
    async fn a_second_paste_replaces_the_value_of_the_page_made_variable() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let admin = file_only_admin(dir.path(), Arc::default());
        for value in ["sk-o5-first", "sk-o5-second"] {
            let pasted = paste(&admin, "sales", "llm.api_key_env", value).await;
            assert_eq!(pasted.status, 200, "{}", body_text(&pasted));
            let answer: serde_json::Value = serde_json::from_slice(&pasted.body).expect("json");
            assert_eq!(answer["name"], "NS_BOT_SALES_LLM_KEY", "{answer}");
        }
        let env = env_of(dir.path());
        assert_eq!(
            env.get("NS_BOT_SALES_LLM_KEY").map(String::as_str),
            Some("sk-o5-second")
        );
        assert_eq!(env.len(), 1, "{:?}", env.keys().collect::<Vec<_>>());
    }

    /// Page plan O5 (3e): a name already in `.env` is taken, so the paste gets `_2` and the
    /// variable that was there keeps its value.
    #[tokio::test]
    async fn a_pasted_key_whose_name_is_taken_gets_the_next_number() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let mut env = std::collections::BTreeMap::new();
        env.insert("NS_BOT_SALES_LLM_KEY".to_string(), "kept".to_string());
        secrets::write(&dir.path().join(secrets::SECRETS_FILE), &env).expect(".env");
        let admin = file_only_admin(dir.path(), Arc::default());
        let pasted = paste(&admin, "sales", "llm.api_key_env", "sk-o5-new").await;
        assert_eq!(pasted.status, 200, "{}", body_text(&pasted));
        let answer: serde_json::Value = serde_json::from_slice(&pasted.body).expect("json");
        assert_eq!(answer["name"], "NS_BOT_SALES_LLM_KEY_2", "{answer}");
        let env = env_of(dir.path());
        assert_eq!(
            env.get("NS_BOT_SALES_LLM_KEY").map(String::as_str),
            Some("kept")
        );
        assert_eq!(
            env.get("NS_BOT_SALES_LLM_KEY_2").map(String::as_str),
            Some("sk-o5-new")
        );
    }

    /// Page plan O5 (3e): a pasted key's value is in no answer: not the paste's, not the state's,
    /// not the vault's.
    #[tokio::test]
    async fn no_answer_carries_a_pasted_key_s_value() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let admin = file_only_admin(dir.path(), Arc::default());
        let value = "sk-o5-never-shown";
        let pasted = paste(&admin, "sales", "llm.api_key_env", value).await;
        assert_eq!(pasted.status, 200, "{}", body_text(&pasted));
        assert!(!body_text(&pasted).contains(value));
        for path in ["/api/state", "/api/vault"] {
            let read = route(&admin, &request("GET", path, Some("the-token"), "")).await;
            assert_eq!(read.status, 200, "{path}");
            assert!(body_text(&read).contains("NS_BOT_SALES_LLM_KEY"), "{path}");
            assert!(!body_text(&read).contains(value), "{path}");
        }
    }

    /// Page plan O5: a paste is a save the process behind the page is told of, as a settings save.
    #[tokio::test]
    async fn a_pasted_key_is_applied_as_a_settings_save() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let hooks = Arc::new(FileOnlyHooks::default());
        let admin = file_only_admin(dir.path(), Arc::clone(&hooks));
        let pasted = paste(&admin, "returns", "llm.api_key_env", "sk-o5").await;
        assert_eq!(pasted.status, 200, "{}", body_text(&pasted));
        let answer: serde_json::Value = serde_json::from_slice(&pasted.body).expect("json");
        assert_eq!(answer["applied"]["kind"], "saved", "{answer}");
        let saved = hooks
            .saved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(saved, [Saved::Settings]);
    }

    /// Page plan O5 (3e): a bot's row carries its own value of each Shared field it may set (null
    /// where it takes Shared's) and its key fields beside Shared's; the state says which bots set
    /// their own value of each Shared field.
    #[tokio::test]
    async fn the_state_shows_own_values_key_fields_and_overrides() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(
            dir.path(),
            "model = \"m\"\nmemory.window_turns = 10\nllm.api_key_env = \"NS_TEST_O5_OWN\"\n",
        );
        let mut env = std::collections::BTreeMap::new();
        env.insert("NS_TEST_O5_OWN".to_string(), "v".to_string());
        secrets::write(&dir.path().join(secrets::SECRETS_FILE), &env).expect(".env");
        let admin = file_only_admin(dir.path(), Arc::default());
        let state = rows(&admin).await;
        let (sales, returns) = (&state["bots"][0], &state["bots"][1]);
        assert_eq!(sales["own"]["memory.window_turns"], 10, "{sales}");
        assert!(sales["own"]["chat.elements"].is_null(), "{sales}");
        assert!(returns["own"]["memory.window_turns"].is_null(), "{returns}");
        assert_eq!(
            sales["keys"]["llm.api_key_env"],
            serde_json::json!({
                "own": { "name": "NS_TEST_O5_OWN", "set": true },
                "shared": { "name": "OPENROUTER_API_KEY", "set": false },
            })
        );
        assert!(
            returns["keys"]["llm.api_key_env"]["own"].is_null(),
            "{returns}"
        );
        assert_eq!(
            sales["keys"]["telegram_token_env"],
            serde_json::json!({ "own": null, "shared": null })
        );
        let overrides = &state["overrides"];
        assert_eq!(
            overrides["memory.window_turns"],
            serde_json::json!(["sales"])
        );
        assert_eq!(overrides["llm.api_key_env"], serde_json::json!(["sales"]));
        assert_eq!(overrides["llm.emitter.model"], serde_json::json!(["sales"]));
        assert_eq!(overrides["chat.elements"], serde_json::json!([]));
    }

    /// Review S2: a bot on a provider of its own that names no key carries the variable its
    /// provider resolves to beside Shared's, so the page can tell the two apart.
    #[tokio::test]
    async fn a_bot_on_its_own_provider_carries_the_key_its_provider_resolves_to() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(
            dir.path(),
            "model = \"mistral-small-latest\"\nllm.provider = \"mistral\"\n",
        );
        let admin = file_only_admin(dir.path(), Arc::default());
        let state = rows(&admin).await;
        let sales = &state["bots"][0];
        assert!(sales["problem"].is_null(), "{sales}");
        let key = &sales["keys"]["llm.api_key_env"];
        assert_eq!(
            key["resolved"],
            serde_json::json!({ "name": "MISTRAL_API_KEY", "set": false }),
            "{sales}"
        );
        assert_eq!(key["shared"]["name"], "OPENROUTER_API_KEY", "{sales}");
    }

    /// Review S2: a bot on Shared's provider with no key of its own resolves to Shared's key.
    #[tokio::test]
    async fn a_bot_on_shared_s_provider_resolves_to_shared_s_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let admin = file_only_admin(dir.path(), Arc::default());
        let state = rows(&admin).await;
        let returns = &state["bots"][1];
        assert_eq!(
            returns["keys"]["llm.api_key_env"]["resolved"]["name"], "OPENROUTER_API_KEY",
            "{returns}"
        );
    }

    /// Fix review 3a: a bot's resolved key comes from its own entry, so another bot the loader
    /// refuses does not take it away.
    #[tokio::test]
    async fn a_refused_bot_beside_it_leaves_a_bot_s_resolved_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\n\n\
             [[bots]]\nid = \"sales\"\nmodel = \"mistral-small-latest\"\nllm.provider = \"mistral\"\n\n\
             [[bots]]\nid = \"returns\"\nllm.provider = \"no-such-provider\"\n",
        )
        .expect("the config");
        let admin = file_only_admin(dir.path(), Arc::default());
        let state = rows(&admin).await;
        let (sales, returns) = (&state["bots"][0], &state["bots"][1]);
        assert!(returns["problem"].is_string(), "{returns}");
        assert_eq!(
            sales["keys"]["llm.api_key_env"]["resolved"],
            serde_json::json!({ "name": "MISTRAL_API_KEY", "set": false }),
            "{sales}"
        );
    }

    /// Fix review 3b: a bot on a local provider that names no key says it needs none, rather
    /// than leaving the page to name Shared's.
    #[tokio::test]
    async fn a_bot_on_a_local_provider_resolves_to_no_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(
            dir.path(),
            "model = \"llama3\"\nllm.provider = \"ollama\"\n",
        );
        let admin = file_only_admin(dir.path(), Arc::default());
        let state = rows(&admin).await;
        let sales = &state["bots"][0];
        assert!(sales["problem"].is_null(), "{sales}");
        assert_eq!(
            sales["keys"]["llm.api_key_env"]["resolved"],
            serde_json::json!({ "local": true }),
            "{sales}"
        );
    }

    /// Fix review 8: the page token is refused whatever its letter case, as a key variable and
    /// through the secrets routes; Windows variable names ignore case.
    #[tokio::test]
    async fn the_page_token_is_refused_in_any_letter_case() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let admin = file_only_admin(dir.path(), Arc::default());
        let before = config_of(dir.path());
        let lower = ADMIN_TOKEN_VAR.to_ascii_lowercase();
        let body = serde_json::json!({ "values": { "llm.api_key_env": lower } }).to_string();
        let refused = post(&admin, "/api/settings", &body).await;
        assert_eq!(refused.status, 400, "{}", body_text(&refused));
        assert_eq!(config_of(dir.path()), before);
        let body = serde_json::json!({ "name": lower, "value": "chosen-by-the-page" }).to_string();
        let refused = post(&admin, "/api/secret", &body).await;
        assert_eq!(refused.status, 400, "{}", body_text(&refused));
        assert!(
            body_text(&refused).contains("own token"),
            "{}",
            body_text(&refused)
        );
        assert!(!env_of(dir.path()).contains_key(&lower));
    }

    /// Review S3: the page's own token is refused as the variable of every Shared field that
    /// names one, saying why, and config.toml is left as it was.
    #[tokio::test]
    async fn the_page_token_is_refused_as_any_shared_key_variable() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let admin = file_only_admin(dir.path(), Arc::default());
        let before = config_of(dir.path());
        let paths: Vec<&str> = schema::fields()
            .filter(|f| f.owner == schema::Owner::Config)
            .filter(|f| f.kind == schema::Kind::EnvName || f.path.ends_with("_env"))
            .map(|f| f.path)
            .collect();
        assert!(paths.contains(&"llm.api_key_env"), "{paths:?}");
        for path in paths {
            let body = serde_json::json!({ "values": { path: ADMIN_TOKEN_VAR } }).to_string();
            let refused = post(&admin, "/api/settings", &body).await;
            assert_eq!(refused.status, 400, "{path}");
            assert!(
                body_text(&refused).contains("is this page's own token"),
                "{path}: {}",
                body_text(&refused)
            );
        }
        assert_eq!(config_of(dir.path()), before);
    }

    /// Review S3: the page's own token is refused as the variable of a bot's key fields too.
    #[tokio::test]
    async fn the_page_token_is_refused_as_a_bot_s_key_variable() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let admin = file_only_admin(dir.path(), Arc::default());
        let before = config_of(dir.path());
        for path in KEY_FIELDS {
            let body = serde_json::json!({ "bot": "sales", "values": { path: ADMIN_TOKEN_VAR } })
                .to_string();
            let refused = post(&admin, "/api/settings", &body).await;
            assert_eq!(refused.status, 400, "{path}");
            assert!(
                body_text(&refused).contains("is this page's own token"),
                "{path}: {}",
                body_text(&refused)
            );
        }
        assert_eq!(config_of(dir.path()), before);
    }

    /// Review S4: a paste never writes over a variable another bot names. Returns names the
    /// variable the page made for Sales, so Sales's next paste gets `_2` and the first value
    /// stays in `.env`.
    #[tokio::test]
    async fn a_paste_never_overwrites_a_variable_another_bot_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\n\n[[bots]]\nid = \"sales\"\n\
             llm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"\n\n[[bots]]\nid = \"returns\"\n\
             llm.api_key_env = \"NS_BOT_SALES_LLM_KEY\"\n",
        )
        .expect("the config");
        let mut env = std::collections::BTreeMap::new();
        env.insert("NS_BOT_SALES_LLM_KEY".to_string(), "first".to_string());
        secrets::write(&dir.path().join(secrets::SECRETS_FILE), &env).expect(".env");
        let admin = file_only_admin(dir.path(), Arc::default());
        let pasted = paste(&admin, "sales", "llm.api_key_env", "sk-s4-second").await;
        assert_eq!(pasted.status, 200, "{}", body_text(&pasted));
        let answer: serde_json::Value = serde_json::from_slice(&pasted.body).expect("json");
        assert_eq!(answer["name"], "NS_BOT_SALES_LLM_KEY_2", "{answer}");
        let env = env_of(dir.path());
        assert_eq!(
            env.get("NS_BOT_SALES_LLM_KEY").map(String::as_str),
            Some("first")
        );
        assert_eq!(
            env.get("NS_BOT_SALES_LLM_KEY_2").map(String::as_str),
            Some("sk-s4-second")
        );
    }

    /// Page plan O5 (3e): each vault entry says which bots name it and whether Shared does.
    #[tokio::test]
    async fn the_vault_says_which_bots_and_whether_shared_name_a_variable() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\n\n[[bots]]\nid = \"sales\"\n\
             llm.api_key_env = \"NS_TEST_O5_OWN\"\n\n[[bots]]\nid = \"returns\"\n\
             telegram_token_env = \"NS_TEST_O5_OWN\"\n",
        )
        .expect("the config");
        let mut env = std::collections::BTreeMap::new();
        env.insert("NS_TEST_O5_SPARE".to_string(), "v".to_string());
        secrets::write(&dir.path().join(secrets::SECRETS_FILE), &env).expect(".env");
        let admin = file_only_admin(dir.path(), Arc::default());
        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&vault.body).expect("json");
        let own = vault_entry(&answered, "NS_TEST_O5_OWN");
        assert_eq!(
            own["bots"],
            serde_json::json!(["sales", "returns"]),
            "{own}"
        );
        assert_eq!(own["shared"], false, "{own}");
        let shared = vault_entry(&answered, "OPENROUTER_API_KEY");
        assert_eq!(shared["bots"], serde_json::json!([]), "{shared}");
        assert_eq!(shared["shared"], true, "{shared}");
        let spare = vault_entry(&answered, "NS_TEST_O5_SPARE");
        assert_eq!(spare["bots"], serde_json::json!([]), "{spare}");
        assert_eq!(spare["shared"], false, "{spare}");
    }

    /// Page plan O5 (Q12): a variable bots still name is not removed; the refusal names the bots
    /// and where, and `.env` keeps it.
    #[tokio::test]
    async fn removing_a_variable_bots_name_is_refused_naming_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\n\n[[bots]]\nid = \"sales\"\n\
             llm.api_key_env = \"NS_TEST_O5_OWN\"\n\n[[bots]]\nid = \"returns\"\n\
             llm.api_key_env = \"NS_TEST_O5_OWN\"\n",
        )
        .expect("the config");
        let mut env = std::collections::BTreeMap::new();
        env.insert("NS_TEST_O5_OWN".to_string(), "v".to_string());
        secrets::write(&dir.path().join(secrets::SECRETS_FILE), &env).expect(".env");
        let admin = file_only_admin(dir.path(), Arc::default());
        let refused = post(&admin, "/api/secret/remove", r#"{"name":"NS_TEST_O5_OWN"}"#).await;
        assert_eq!(refused.status, 400);
        let said = body_text(&refused);
        assert!(said.contains("of sales and returns"), "{said}");
        assert!(said.contains("bots.sales.llm.api_key_env"), "{said}");
        assert!(said.contains("bots.returns.llm.api_key_env"), "{said}");
        assert!(env_of(dir.path()).contains_key("NS_TEST_O5_OWN"));
    }

    /// Page plan O5 (Q12): a variable Shared names is not removed either; the refusal says it is
    /// Shared's, so every bot's not on its own key.
    #[tokio::test]
    async fn removing_a_variable_shared_names_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        keyed_bots(dir.path(), "");
        let mut env = std::collections::BTreeMap::new();
        env.insert("OPENROUTER_API_KEY".to_string(), "v".to_string());
        secrets::write(&dir.path().join(secrets::SECRETS_FILE), &env).expect(".env");
        let admin = file_only_admin(dir.path(), Arc::default());
        let refused = post(
            &admin,
            "/api/secret/remove",
            r#"{"name":"OPENROUTER_API_KEY"}"#,
        )
        .await;
        assert_eq!(refused.status, 400);
        let said = body_text(&refused);
        assert!(
            said.contains("of Shared, so of every bot not on its own key"),
            "{said}"
        );
        assert!(env_of(dir.path()).contains_key("OPENROUTER_API_KEY"));
    }
}
