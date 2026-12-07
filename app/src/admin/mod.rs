//! `ns-app admin`: a page for setting this deployment up.
//!
//! What it is for is the hour before anything works — choosing a provider,
//! naming the variable its key lives in, putting the key there, adding a
//! company, giving that company a signing key — done in a form instead of in
//! four files and a shell. It is a *setup* tool, not an operations console:
//! it shows no conversations, no logs and no spend.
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
//! Beyond that it is one printed token per run, presented as a bearer
//! credential on every API call, because "on loopback" is not an
//! authorisation argument on a machine with more than one user or a browser
//! that runs other people's javascript.
//!
//! The token is minted per run and never stored, so closing the process ends
//! every session it had.
//!
//! # Map
//!
//! | module       | what it owns                                        |
//! |--------------|-----------------------------------------------------|
//! | [`document`] | changing one key in a TOML file, comments and all   |
//! | [`schema`]   | which keys the page may set, and what each means    |
//! | [`secrets`]  | the values the config only names                    |
//! | this file    | the socket, the routes, and who may call them       |

mod document;
mod flows;
mod library;
mod schema;
pub(crate) mod secrets;
mod try_chat;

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
const ASSETS: [(&str, &str, &str); 3] = [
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
];

/// The most a save may be. A persona is prose; nothing here is a file
/// upload.
const MAX_BODY: usize = 256 * 1024;

pub(crate) struct Admin {
    /// The directory holding `config.toml` and `tenants/`. Everything this
    /// page reads or writes is under it.
    root: PathBuf,
    token: String,
    /// The Flows page's test chats, kept in memory only and gone when the process ends.
    chats: try_chat::Chats,
}

/// Serves until the process is stopped. Prints the one URL that works.
pub(crate) async fn run(root: PathBuf, listen: &str) -> Result<(), String> {
    let addr: SocketAddr = listen
        .parse()
        .map_err(|_| format!("{listen:?} is not a host:port"))?;
    // No `allow_remote` here, deliberately: this page edits credentials and
    // has no TLS. An operator who wants it from another machine has an SSH
    // tunnel, which is the tool for that and is already on their box.
    if !addr.ip().is_loopback() {
        return Err(format!(
            "refusing to serve the settings page on {addr}: it edits credentials and has \
             no TLS, so it is loopback only — forward a port instead"
        ));
    }
    let token = one_time_token();
    let listener = TcpListener::bind(addr)
        .await
        .map_err(|e| format!("{addr}: {e}"))?;
    let bound = listener.local_addr().map_err(|e| e.to_string())?;
    // The token is in the fragment, which is never sent with a request and
    // so reaches no log; the page reads it there and presents it as a bearer
    // credential on each call.
    println!("Settings: http://{bound}/#token={token}");
    println!("(loopback only, and this link ends when this process does)");

    let admin = Arc::new(Admin {
        root,
        token,
        chats: try_chat::Chats::default(),
    });
    loop {
        let Ok((stream, peer)) = listener.accept().await else {
            return Err("the settings listener stopped accepting".into());
        };
        let admin = admin.clone();
        tokio::spawn(async move {
            connection(&admin, stream, peer).await;
        });
    }
}

/// 128 bits of the OS's randomness, hex. Per run, never written down.
fn one_time_token() -> String {
    // The workspace has no rng dependency and this needs one number. The
    // OS's own source is what a dependency would have called anyway; on
    // Windows and Unix alike this file is the interface to it.
    let mut bytes = [0u8; 16];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
        .is_err()
    {
        // No /dev/urandom (Windows): the address of a fresh allocation, the
        // clock and the process id, hashed. Not a key — a token for a
        // loopback page that lives as long as one process.
        let seed = format!(
            "{:p}{}{}",
            Box::into_raw(Box::new(0u8)),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        bytes.copy_from_slice(&nsidentity::hmac_sha256(seed.as_bytes(), b"admin")[..16]);
    }
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
    // its `?company=` stays in the address for the editor to read.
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
    if !authorised(admin, request) {
        return Response::refused(401);
    }
    if let Some(response) = flows::route(admin, request) {
        return response;
    }
    if let Some(response) = try_chat::route(admin, request).await {
        return response;
    }
    match (request.method.as_str(), request.path()) {
        ("GET", "/api/state") => admin.state(),
        ("GET", "/api/vault") => admin.vault(),
        ("GET", "/api/library") => admin.library(),
        ("POST", "/api/library") => admin.save_library(&request.body),
        ("POST", "/api/group") => admin.save_group(&request.body),
        ("POST", "/api/settings") => admin.save_settings(&request.body),
        ("POST", "/api/company") => admin.add_company(&request.body),
        ("POST", "/api/company/rename") => refuse_rename(),
        ("POST", "/api/secret") => admin.save_secret(&request.body),
        ("POST", "/api/secret/remove") => admin.remove_secret(&request.body),
        _ => Response::refused(404),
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
    if !crate::tenant::valid_library_name(&id) {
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
    Ok(crate::tenant::bot_flow_root(&admin.root, &id))
}

/// Constant-time, because a comparison that stops at the first wrong byte
/// tells a local script how much of the token it has guessed.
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

#[derive(serde::Deserialize)]
struct SaveRequest {
    /// The company this is for, or absent for the process itself.
    #[serde(default)]
    company: Option<String>,
    values: std::collections::HashMap<String, serde_json::Value>,
}

#[derive(serde::Deserialize)]
struct CompanyRequest {
    id: String,
}

#[derive(serde::Deserialize)]
struct GroupRequest {
    company: String,
    name: String,
    #[serde(default)]
    modules: Vec<String>,
    /// Take it out rather than write it.
    #[serde(default)]
    remove: bool,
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
    companies: Vec<String>,
    /// The process's own config, which is a reader of the library too.
    base: AppConfig,
    /// Each company's overlay as parsed on its own — what says which
    /// library things it *names*, which the merged config has already
    /// resolved away.
    configs: Vec<(String, AppConfig)>,
    summaries: Vec<CompanySummary>,
    process_values: serde_json::Value,
    company_values: serde_json::Value,
    named: Vec<secrets::Reference>,
}

/// One row of the company list: what an operator needs to see without
/// opening anything — who it is, what it runs on, how a message reaches it,
/// and whether it can work at all yet.
#[derive(serde::Serialize)]
struct CompanySummary {
    id: String,
    /// The model this company's emitter runs.
    model: String,
    /// Whether that model is its own choice or the process's. A page that
    /// showed only the model would make every company look configured.
    own_model: bool,
    /// The ways in it is reachable by. Empty means nothing can reach it —
    /// which is a normal state for a company added a minute ago, and not
    /// one to leave silent.
    reach: Vec<String>,
    /// How many of its variables have no value. The one number that says
    /// "this company will not work yet".
    missing: usize,
    /// Why its overlay does not load, when it does not. A row that showed a
    /// plausible model for a company the loader refuses would be the page
    /// disagreeing with startup, which is the one thing it is here to
    /// prevent.
    problem: Option<String>,
}

/// The model this config's emitter resolves to, or the reason it does not.
/// The reason is the one startup would print, so an operator reading the row
/// is reading the error they would otherwise have met at the next restart.
fn emitter_model(llm: &crate::config::LlmConfig) -> Result<String, String> {
    llm.roles()?
        .into_iter()
        .find(|target| target.role == crate::config::Role::Emitter)
        .map(|target| target.model)
        .ok_or_else(|| "no emitter role resolves".to_string())
}

/// The ways a message can arrive for this company. Both are properties of
/// what it holds, never of a route it was given: there is one socket and one
/// endpoint for the whole process, and a company is told apart by the
/// credential or by the account id inside a signed payload.
///
/// A token it signs counts only under `serve.auth = "jwt"`: under `shared`
/// the socket reads one token for everyone and never a company's signing key.
fn reachable_by(overlay: &AppConfig) -> Vec<String> {
    let mut ways = Vec::new();
    if overlay.serve.auth == crate::config::AuthMode::Jwt
        && !overlay.auth.signing_key_envs.is_empty()
    {
        ways.push("a token it signs".to_string());
    }
    if overlay
        .whatsapp
        .as_ref()
        .is_some_and(|w| !w.phone_number_id.trim().is_empty())
    {
        ways.push("WhatsApp".to_string());
    }
    ways
}

/// This company's variables that have no value yet. Under `shared` its
/// signing keys are read by nothing, so a missing one is not counted: "Add
/// company" still writes one, so a later switch to `jwt` works.
fn missing_values(
    id: &str,
    named: &[secrets::Reference],
    entries: &[secrets::SecretStatus],
    auth: crate::config::AuthMode,
) -> usize {
    let mut theirs: Vec<&str> = Vec::new();
    for reference in named.iter().filter(|r| {
        r.company.as_deref() == Some(id)
            && (auth == crate::config::AuthMode::Jwt || r.path != "auth.signing_key_envs")
    }) {
        if !theirs.contains(&reference.name.as_str()) {
            theirs.push(&reference.name);
        }
    }
    theirs
        .iter()
        .filter(|name| !entries.iter().any(|e| e.name == **name && e.set))
        .count()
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

    fn company_path(&self, id: &str) -> PathBuf {
        self.root
            .join(crate::tenant::TENANT_DIR)
            .join(format!("{id}.toml"))
    }

    /// Everything the page draws itself from, in one call: the two field
    /// schemas, the current value of each, the companies, and which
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
                // config.toml and of each company's file, every path of both.
                "sections": schema::SECTIONS,
                "process": { "values": survey.process_values },
                "company": { "values": survey.company_values },
                // How a client proves who it is: the page shows the shared
                // token or the signing keys by it.
                "auth": match survey.base.serve.auth {
                    crate::config::AuthMode::Shared => "shared",
                    crate::config::AuthMode::Jwt => "jwt",
                },
                "companies": survey.companies,
                "summaries": survey.summaries,
                // S5d: the bots config.toml lists, for the Flows tab's picker.
                "bots": survey.base.bots.iter()
                    .map(|b| serde_json::json!({ "id": b.id }))
                    .collect::<Vec<_>>(),
                // Per company, name → the modules that group may reach.
                // Nothing enforces it yet; the page says so.
                "groups": survey.configs.iter()
                    .map(|(id, c)| (id.clone(), serde_json::json!(c.groups)))
                    .collect::<serde_json::Map<String, serde_json::Value>>(),
                "secrets": secrets::status(&self.root, &survey.named),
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
        Response::json(
            200,
            &serde_json::json!({
                "entries": secrets::vault(&self.root, &wanted),
                "secretsFile": secrets::SECRETS_FILE,
            }),
        )
    }

    /// The shared library: every persona and module, each carrying the
    /// companies that name it. The readers travel with the thing because
    /// the page has to name them before an edit, not after.
    fn library(&self) -> Response {
        let survey = match self.survey() {
            Ok(survey) => survey,
            Err(e) => return Response::json(200, &serde_json::json!({ "error": e })),
        };
        Response::json(
            200,
            &serde_json::json!({
                "entries": library::list(&self.root, &survey.base, &survey.configs),
            }),
        )
    }

    fn save_library(&self, body: &[u8]) -> Response {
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

    /// One group, written or removed.
    ///
    /// Groups do not go through [`schema`]'s allowlist because their names
    /// are the operator's, and a fixed list of dotted paths cannot hold a
    /// name nobody has chosen yet. The property the allowlist exists for is
    /// kept another way: this writes under `groups.` and nowhere else, and
    /// the name is checked against the same charset a library name is, so a
    /// caller cannot walk out of the table with a dotted name.
    fn save_group(&self, body: &[u8]) -> Response {
        let Ok(request) = serde_json::from_slice::<GroupRequest>(body) else {
            return Response::refused(400);
        };
        let id = request.company.trim();
        if !self.company_ids().iter().any(|known| known == id) {
            return bad_request(format!("no company {id:?} is configured"));
        }
        let name = request.name.trim();
        if !library::valid_name(name) {
            return bad_request(format!(
                "{name:?} is not usable as a group name: letters, digits, dashes and \
                 underscores — a dot would make it a table of its own"
            ));
        }
        let path = self.company_path(id);
        let mut doc = match document::read(&path) {
            Ok(doc) => doc,
            Err(e) => return bad_request(e.to_string()),
        };
        let setting = if request.remove {
            Setting::Unset
        } else {
            // A group with no modules is a real thing to say — these people
            // reach nothing — so it is written as an empty list rather than
            // collapsing into a removal the way a cleared field does.
            Setting::List(request.modules.clone())
        };
        if let Err(e) = document::set(&mut doc, &format!("groups.{name}"), setting) {
            return bad_request(e.to_string());
        }
        if let Err(e) = self.would_start(Some(id), &doc) {
            return bad_request(e);
        }
        if let Err(e) = document::write(&path, &doc) {
            return bad_request(e.to_string());
        }
        Response::json(200, &serde_json::json!({ "saved": name }))
    }

    /// The base config, every company's overlay, and every variable the
    /// whole set names — what both `/api/state` and `/api/vault` are built
    /// from, read once so the two can never disagree.
    fn survey(&self) -> Result<Survey, String> {
        // The base config as startup reads it, so the page reports what is
        // in force rather than what the file says in isolation.
        let base_text = std::fs::read_to_string(self.config_path()).unwrap_or_default();
        let mut base = AppConfig::parse(&base_text).map_err(|e| e.to_string())?;
        let companies = self.company_ids();
        let mut configs = Vec::new();
        let mut company_values = serde_json::Map::new();
        for id in &companies {
            let doc = document::read(&self.company_path(id)).map_err(|e| e.to_string())?;
            company_values.insert(id.clone(), values_of(&doc));
            let text = doc.to_string();
            if let Ok(mut cfg) = AppConfig::parse(&text) {
                // The one section resolved merged, as the runtime does: a company's `[datastore]`
                // is laid over config.toml's key by key, and the keys it ends up reading are its own.
                cfg.datastore = resolved_datastore(&base_text, Some(&text), id);
                configs.push((id.clone(), cfg));
            }
        }
        if companies.is_empty() {
            base.datastore = resolved_datastore(&base_text, None, crate::DEFAULT_BOT);
        }
        let doc = document::read(&self.config_path()).map_err(|e| e.to_string())?;
        // Deliberately the overlays *alone*: a merged config inherits the
        // base's key variable, which would make every company reference the
        // house key and make it look shared the moment there were two.
        let named = schema::variables_named(&base, &configs);
        let entries = secrets::status(&self.root, &named);
        let base_model = emitter_model(&base.llm).ok();
        // Every company gets a row, including one whose overlay does not
        // parse. That company is exactly the one somebody needs to open and
        // fix, and a list built only from the overlays that loaded would
        // leave it with no row to click.
        let summaries = companies
            .iter()
            .map(|id| {
                if !configs.iter().any(|(known, _)| known == id) {
                    return CompanySummary {
                        id: id.clone(),
                        model: "—".to_string(),
                        own_model: false,
                        reach: Vec::new(),
                        missing: 0,
                        problem: Some(format!(
                            "{}.toml is not a configuration this can read — open it and \
                             fix the line it names at startup",
                            id
                        )),
                    };
                }
                // The model and the ways in are properties of the merged
                // config, because that is the one the company's engine is
                // built from. Running the loader's own merge is what keeps
                // this row and startup from ever disagreeing.
                let merged = crate::tenant::load_one(&base_text, &self.root, id);
                let (model, problem) = match &merged {
                    Ok(tenant) => match emitter_model(&tenant.app.llm) {
                        Ok(model) => (model, None),
                        Err(why) => ("—".to_string(), Some(why)),
                    },
                    Err(e) => ("—".to_string(), Some(e.to_string())),
                };
                CompanySummary {
                    id: id.clone(),
                    // Its own model means the merged config runs something
                    // other than what the process runs — which is true
                    // whether it named the model or named a provider that
                    // carried one. Reading the overlay for a `model` key
                    // would call a company inherited while it ran a model
                    // the process has never heard of.
                    own_model: problem.is_none() && Some(&model) != base_model.as_ref(),
                    model,
                    reach: match &merged {
                        Ok(tenant) => reachable_by(&tenant.app),
                        Err(_) => Vec::new(),
                    },
                    missing: missing_values(id, &named, &entries, base.serve.auth),
                    problem,
                }
            })
            .collect();
        Ok(Survey {
            process_values: values_of(&doc),
            company_values: serde_json::Value::Object(company_values),
            companies,
            base,
            configs,
            summaries,
            named,
        })
    }

    /// Whether the process would start on `doc` once it is written: it has
    /// to parse, and then resolve the way startup resolves it — an unknown
    /// provider parses fine and stops the process anyway. A company's overlay
    /// is judged laid over the base, because that merge is what its engine is
    /// built from. What the environment decides (keys, tokens) is not judged
    /// here: the vault is where those are set, often after this save.
    fn would_start(
        &self,
        company: Option<&str>,
        doc: &toml_edit::DocumentMut,
    ) -> Result<(), String> {
        document::loads_as_config(doc).map_err(|e| e.to_string())?;
        let text = doc.to_string();
        match company {
            // config.toml is every bot in it, each judged as startup builds it. A `tenants/`
            // folder beside it is not judged here: startup refuses it, and these pages still
            // edit it until S5.
            None => {
                let bots =
                    crate::tenant::load_bots(&text, &self.root).map_err(|e| e.to_string())?;
                bots.iter().try_for_each(|bot| bot.app.resolves())
            }
            Some(id) => {
                let base = std::fs::read_to_string(self.config_path()).unwrap_or_default();
                crate::tenant::load_overlay(&base, &text, &self.root, id)
                    .map_err(|e| e.to_string())?
                    .app
                    .resolves()
            }
        }
    }

    fn company_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(self.root.join(crate::tenant::TENANT_DIR))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                (path.extension()? == "toml")
                    .then(|| path.file_stem()?.to_str().map(str::to_string))?
            })
            .collect();
        ids.sort();
        ids
    }

    fn save_settings(&self, body: &[u8]) -> Response {
        let Ok(save) = serde_json::from_slice::<SaveRequest>(body) else {
            return Response::refused(400);
        };
        // Which file, and which owners' fields it takes. A company's file
        // takes its fields only. config.toml takes the process's, and the
        // company's too while there is no company: the process then is the
        // one company. Decided here from tenants/, not from the request, so
        // a page that forgot the company cannot write a WhatsApp account or
        // a signing key into the base every company inherits.
        let (owners, path): (&[schema::Owner], PathBuf) = match &save.company {
            None if self.company_ids().is_empty() => (
                &[schema::Owner::Process, schema::Owner::Company],
                self.config_path(),
            ),
            None => (&[schema::Owner::Process], self.config_path()),
            Some(id) => {
                if !self.company_ids().contains(id) {
                    return bad_request(format!("no company {id:?} is configured"));
                }
                (&[schema::Owner::Company], self.company_path(id))
            }
        };
        let mut doc = match document::read(&path) {
            Ok(doc) => doc,
            Err(e) => return bad_request(e.to_string()),
        };
        for (field_path, value) in &save.values {
            // The schema is the allowlist, not a hint: a path nobody drew a
            // control for is a caller writing keys of its own choosing.
            let Some(field) = owners
                .iter()
                .find_map(|owner| schema::field_of(*owner, field_path))
            else {
                let whose = if save.company.is_some() {
                    "a company's file: it is the process's, saved without a company"
                } else {
                    "config.toml while companies exist: it is each company's own"
                };
                return bad_request(format!(
                    "{field_path} is not a setting this page owns in {whose}"
                ));
            };
            let setting = match to_setting(field, value) {
                Ok(setting) => setting,
                Err(e) => return bad_request(e),
            };
            // A library field's *value* is a file name, which makes it the
            // one place on this page where an accepted key can still carry
            // a path. The loader refuses it too — this is so the operator
            // hears about it now rather than at the next start.
            if let Err(e) = library_names_are_usable(field, &setting) {
                return bad_request(e);
            }
            if let Err(e) = document::set(&mut doc, field_path, setting) {
                return bad_request(e.to_string());
            }
        }
        // The gate: what is written must load, or the next start would fail
        // on a file this page wrote.
        if let Err(e) = self.would_start(save.company.as_deref(), &doc) {
            return bad_request(e);
        }
        if let Err(e) = document::write(&path, &doc) {
            return bad_request(e.to_string());
        }
        Response::json(
            200,
            &serde_json::json!({ "saved": path.display().to_string() }),
        )
    }

    /// A new company is a new overlay with its own database, which is the
    /// one field it cannot sensibly default to the same as everybody's.
    fn add_company(&self, body: &[u8]) -> Response {
        let Ok(request) = serde_json::from_slice::<CompanyRequest>(body) else {
            return Response::refused(400);
        };
        let id = request.id.trim().to_string();
        // The id becomes the first segment of every session this company
        // ever has, so it takes the charset a session segment may use.
        if !nsidentity::valid_claim(&id) {
            return bad_request(format!(
                "{id:?} is not usable as a company id: 1-64 characters of [A-Za-z0-9_.:-], \
                 because it becomes the first segment of every session id"
            ));
        }
        let path = self.company_path(&id);
        if path.exists() {
            return bad_request(format!("{id} already has an overlay at {}", path.display()));
        }
        let mut doc = toml_edit::DocumentMut::new();
        // Its own store, named for it: two companies on one file is refused
        // at startup naming both, and defaulting them all to `ns.sqlite`
        // would make that the normal first experience.
        let _ = document::set(
            &mut doc,
            "store.path",
            Setting::Text(format!("ns-{id}.sqlite")),
        );
        let _ = document::set(
            &mut doc,
            "auth.signing_key_envs",
            Setting::List(vec![format!("NS_SIGNING_KEY_{}", env_suffix(&id))]),
        );
        if let Err(e) = document::write(&path, &doc) {
            return bad_request(e.to_string());
        }
        Response::json(
            200,
            &serde_json::json!({
                "created": id,
                "path": path.display().to_string(),
                "warning": self.shared_with_many(),
            }),
        )
    }

    /// `ns-app serve` refuses more than one company under `serve.auth =
    /// "shared"` (one token for everyone cannot say whose a caller is), and
    /// the save gate judges one company at a time, so the set is checked
    /// here. Said, not refused: the operator may be about to switch to `jwt`,
    /// which is what the page offers next to it.
    fn shared_with_many(&self) -> Option<String> {
        let base = std::fs::read_to_string(self.config_path()).unwrap_or_default();
        let auth = AppConfig::parse(&base).ok()?.serve.auth;
        let companies = self.company_ids();
        (auth == crate::config::AuthMode::Shared && companies.len() > 1).then(|| {
            format!(
                "ns-app serve will refuse to start: {} companies ({}) under serve.auth = \"shared\", \
                 which serves one. Switch serve.auth to \"jwt\": each company's callers then \
                 present a token signed with its own key.",
                companies.len(),
                companies.join(", ")
            )
        })
    }

    fn save_secret(&self, body: &[u8]) -> Response {
        let Ok(request) = serde_json::from_slice::<SecretRequest>(body) else {
            return Response::refused(400);
        };
        if request.value.is_empty() {
            return bad_request("a value was not given".to_string());
        }
        match secrets::set(&self.root, &request.name, &request.value) {
            // Deliberately nothing about the value, not even its length.
            Ok(()) => Response::json(200, &serde_json::json!({ "set": request.name })),
            Err(e) => bad_request(e),
        }
    }

    fn remove_secret(&self, body: &[u8]) -> Response {
        let Ok(request) = serde_json::from_slice::<SecretRequest>(body) else {
            return Response::refused(400);
        };
        // Removing a key one company names breaks that company, and the
        // operator doing it is looking at its row. Removing one that *two*
        // companies name breaks a company that is not on the screen, so it
        // is refused and both are named: the fix is to give one of them its
        // own entry first.
        //
        // A survey that cannot be built is a refusal, not a licence: if one
        // tenant file is unreadable this cannot tell whether the key is
        // shared, and guessing "it is not" is the guess that breaks a
        // company.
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
        let sharing = secrets::owners_referencing(&survey.named, &request.name);
        if sharing.len() > 1 {
            return bad_request(format!(
                "{} is the key {} {} use — removing it would stop the one you are not \
                 looking at. Give one of them its own variable first.",
                request.name,
                sharing.join(" and "),
                if sharing.len() == 2 { "both" } else { "all" }
            ));
        }
        match secrets::remove(&self.root, &request.name) {
            Ok(()) => Response::json(200, &serde_json::json!({ "removed": request.name })),
            Err(e) => bad_request(e),
        }
    }
}

/// A `[library]` field carries a name that becomes a file name, so its
/// value is checked the way the loader checks it. Every other field's value
/// is only ever a value.
fn library_names_are_usable(field: &schema::Field, setting: &Setting) -> Result<(), String> {
    let names: Vec<&String> = match (field.kind, setting) {
        (schema::Kind::PersonaRef, Setting::Text(name)) => vec![name],
        (schema::Kind::ModuleRefs, Setting::List(names)) => names.iter().collect(),
        _ => return Ok(()),
    };
    for name in names {
        if !library::valid_name(name) {
            return Err(format!(
                "{name:?} is not usable as a library name: letters, digits, dashes and \
                 underscores, because it names a file under personas/ or modules/"
            ));
        }
    }
    Ok(())
}

fn bad_request(detail: String) -> Response {
    Response::json(400, &serde_json::json!({ "error": detail }))
}

/// H3. A company's id is the first segment of every session id it has ever
/// had and the name of its store file, so a rename would leave its history
/// addressed by a name nothing answers to. The route exists only to say
/// that in words: the page does not offer the control, and a caller that
/// went looking for it gets the reason rather than a bare 404.
///
/// Copying is not offered either — it would be the same id problem with an
/// extra database, and the two companies would share every variable the
/// copy inherited without either page saying so.
fn refuse_rename() -> Response {
    bad_request(
        "a company cannot be renamed: its id is the first segment of every session id it \
         has ever had and the name of its store file, and neither of those follows. Add \
         the new company and move the conversations deliberately, or keep the id and \
         change what it is called on its persona."
            .to_string(),
    )
}

fn env_suffix(id: &str) -> String {
    id.to_uppercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Every field's current value in this file, for the page to fill its forms in.
/// A `[datastore]` as `tenant::resolve_datastore` reads it, or `None` when there is none or it
/// does not check: a section that does not check is refused at save and named at startup, and the
/// survey only needs the key variables of one that would run.
fn resolved_datastore(
    base_text: &str,
    overlay_text: Option<&str>,
    id: &str,
) -> Option<nsdatastore::DatastoreConfig> {
    crate::tenant::datastore_of(base_text, overlay_text, id)
        .ok()
        .flatten()
}

fn values_of(doc: &toml_edit::DocumentMut) -> serde_json::Value {
    let mut values = serde_json::Map::new();
    for field in schema::fields() {
        let value = match document::get(doc, field.path) {
            Some(Setting::Text(s)) => serde_json::Value::String(s),
            Some(Setting::Number(n)) => serde_json::Value::from(n),
            Some(Setting::Flag(b)) => serde_json::Value::Bool(b),
            Some(Setting::List(items)) => serde_json::Value::from(items),
            Some(Setting::Unset) | None => serde_json::Value::Null,
        };
        values.insert(field.path.to_string(), value);
    }
    serde_json::Value::Object(values)
}

/// What the page sent, as the field says it must be. A number that arrived
/// as text is parsed here rather than written as a string, because the
/// config would then refuse to load and the page would blame the save.
fn to_setting(field: &schema::Field, value: &serde_json::Value) -> Result<Setting, String> {
    use schema::Kind;
    // Empty means "leave it to the default", which is a removal rather than
    // an empty string.
    if value.is_null() || value.as_str().is_some_and(|s| s.trim().is_empty()) {
        return Ok(Setting::Unset);
    }
    Ok(match field.kind {
        Kind::Number => {
            let n = match value {
                serde_json::Value::Number(n) => n.as_i64(),
                serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
                _ => None,
            };
            Setting::Number(n.ok_or_else(|| format!("{} takes a number", field.label))?)
        }
        Kind::Flag => Setting::Flag(match value {
            serde_json::Value::Bool(b) => *b,
            serde_json::Value::String(s) => s == "true",
            _ => return Err(format!("{} is on or off", field.label)),
        }),
        Kind::List | Kind::ModuleRefs => {
            let items: Vec<String> = match value {
                serde_json::Value::Array(items) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect(),
                serde_json::Value::String(s) => s
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect(),
                _ => return Err(format!("{} takes a list", field.label)),
            };
            if items.is_empty() {
                return Ok(Setting::Unset);
            }
            Setting::List(items)
        }
        Kind::Choice => {
            let chosen = value.as_str().unwrap_or_default().to_string();
            if !field.choices.contains(&chosen.as_str()) {
                return Err(format!(
                    "{} is one of: {}",
                    field.label,
                    field.choices.join(", ")
                ));
            }
            Setting::Text(chosen)
        }
        Kind::Text | Kind::Paragraph | Kind::EnvName | Kind::PersonaRef => {
            Setting::Text(value.as_str().unwrap_or_default().to_string())
        }
    })
}

/// Adds `.env` to `.gitignore` if it is not already covered, so the first
/// secret written is not the one that gets committed. Silent if there is no
/// `.gitignore`: a directory that is not a repository needs no line.
pub(crate) fn keep_secrets_out_of_git(root: &Path) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn admin(root: &Path) -> Arc<Admin> {
        Arc::new(Admin {
            root: root.to_path_buf(),
            token: "the-token".into(),
            chats: Default::default(),
        })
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
            ("POST", "/api/company"),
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

    /// UI-1. A company's editor is the shell with its `?company=`: the
    /// address keeps it, and the shell's scripts read it from there.
    #[tokio::test]
    async fn flows_with_a_company_serves_the_shell() {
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
            "no company named: the shared library"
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
        assert_eq!(
            answered["bots"],
            serde_json::json!([{ "id": "acme" }, { "id": "beta" }])
        );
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

    /// S5e, UI-1. A bot's flow editor is the shell's Flows tab, and the
    /// bar's bot picker is what scopes it to a bot (a reload with
    /// `?bot=<id>`).
    #[tokio::test]
    async fn the_shell_carries_the_flows_tab_and_the_bot_picker() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let page = route(&admin, &request("GET", "/", None, "")).await;
        let html = String::from_utf8(page.body).expect("the page is UTF-8");
        assert!(html.contains(r#"data-tab="flows""#), "the Flows tab");
        assert!(html.contains(r#"id="flows-app""#), "the editor's container");
        assert!(html.contains(r#"id="shell-bot""#), "the bot picker");
        assert!(
            html.contains(r#"query.set("bot", id)"#),
            "a bot is chosen by ?bot="
        );
        assert!(!html.contains("<iframe"), "no editor in a frame");
    }

    /// S5e. The shell offers "Shared library" beside the bots and picks none by itself, and
    /// neither the shell nor the served editor asks for a company any more.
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

    /// S3: config.toml with `[[bots]]` saves beside a `tenants/` folder, which startup refuses but
    /// these pages still edit; the bots are kept, and a save that breaks one is refused.
    #[tokio::test]
    async fn admin_saves_config_with_bots_beside_a_tenants_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let before = "[serve]\nmax_connections = 8\n\n[[bots]]\nid = \"sales\"\n\
                      persona_text = \"We sell.\"\n\n[[bots]]\nid = \"returns\"\n";
        std::fs::write(dir.path().join("config.toml"), before).expect("the config");
        std::fs::create_dir(dir.path().join(crate::tenant::TENANT_DIR)).expect("tenants dir");
        std::fs::write(
            dir.path().join(crate::tenant::TENANT_DIR).join("acme.toml"),
            "[persona]\ntext = \"acme\"\n",
        )
        .expect("the overlay");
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

    /// A company's overlay is judged laid over the base, the way its engine
    /// is built from it.
    #[tokio::test]
    async fn a_company_save_is_judged_merged_with_the_base() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        std::fs::create_dir(dir.path().join("tenants")).expect("tenants");
        let overlay = "[store]\npath = \"ns-acme.sqlite\"\n";
        std::fs::write(dir.path().join("tenants").join("acme.toml"), overlay).expect("overlay");
        let admin = admin(dir.path());

        let refused = save(
            &admin,
            r#"{"company":"acme","values":{"llm.provider":"nosuchprovider"}}"#,
        )
        .await;
        assert_eq!(refused.status, 400);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("tenants").join("acme.toml")).expect("reads"),
            overlay
        );

        // A model on its own inherits the base's provider, which resolves.
        let saved = save(
            &admin,
            r#"{"company":"acme","values":{"llm.emitter.model":"qwen2.5:7b"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));
    }

    #[tokio::test]
    async fn a_new_company_gets_its_own_store_and_its_own_key_variable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let created = route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;
        assert_eq!(created.status, 200);

        let text = std::fs::read_to_string(dir.path().join("tenants").join("acme.toml"))
            .expect("the overlay");
        // Two companies on one database is refused at startup naming both,
        // so a new one never starts out sharing.
        assert!(text.contains("ns-acme.sqlite"), "{text}");
        assert!(text.contains("NS_SIGNING_KEY_ACME"), "{text}");

        // And the same id twice is refused rather than overwriting.
        let again = route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;
        assert_eq!(again.status, 400);
    }

    #[tokio::test]
    async fn a_company_id_that_could_not_be_a_session_segment_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        for bad in ["a/b", "", "with space", "../escape"] {
            let body = serde_json::json!({ "id": bad }).to_string();
            let refused = route(
                &admin,
                &request("POST", "/api/company", Some("the-token"), &body),
            )
            .await;
            assert_eq!(refused.status, 400, "{bad:?} was accepted");
        }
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

    /// Two overlays, one `[llm] api_key_env`.
    fn two_companies_on_one_key(root: &Path) {
        std::fs::write(
            root.join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\napi_key_env = \"NS_TEST_ADMIN_HOUSE\"\n",
        )
        .expect("the config");
        std::fs::create_dir_all(root.join("tenants")).expect("tenants");
        for id in ["acme", "beta"] {
            std::fs::write(
                root.join("tenants").join(format!("{id}.toml")),
                format!(
                    "[store]\npath = \"ns-{id}.sqlite\"\n\
                     [llm]\nprovider = \"groq\"\napi_key_env = \"NS_TEST_ADMIN_BOTH\"\n"
                ),
            )
            .expect("the overlay");
        }
    }

    /// T1.4 / H1. Two companies naming one key share the provider's quota
    /// and, by the throttle's key of (base URL, key hash), one throttle.
    /// The row names both, so it is never something to discover later.
    #[tokio::test]
    async fn a_key_two_companies_reference_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        two_companies_on_one_key(dir.path());
        let admin = admin(dir.path());

        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        assert_eq!(vault.status, 200);
        let answered: serde_json::Value =
            serde_json::from_slice(&vault.body).expect("the vault is json");
        let entries = answered["entries"].as_array().expect("entries");

        let both = entries
            .iter()
            .find(|e| e["name"] == "NS_TEST_ADMIN_BOTH")
            .expect("the shared entry");
        assert_eq!(both["shared"], true, "{both}");
        assert_eq!(both["companies"], serde_json::json!(["acme", "beta"]));

        // The process's own key is named by nobody's overlay, so it is not
        // shared however many companies the deployment has.
        let house = entries
            .iter()
            .find(|e| e["name"] == "NS_TEST_ADMIN_HOUSE")
            .expect("the process key");
        assert_eq!(house["shared"], false, "{house}");
    }

    /// T1.2. Removing a key one company names is its own business; removing
    /// one two companies name breaks the company that is not on the screen.
    #[tokio::test]
    async fn removing_a_key_two_companies_reference_is_refused_naming_both() {
        let dir = tempfile::tempdir().expect("tempdir");
        two_companies_on_one_key(dir.path());
        let admin = admin(dir.path());
        secrets::set(dir.path(), "NS_TEST_ADMIN_BOTH", "shared-value").expect("sets");
        secrets::set(dir.path(), "NS_TEST_ADMIN_HOUSE", "house-value").expect("sets");

        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/secret/remove",
                Some("the-token"),
                r#"{"name":"NS_TEST_ADMIN_BOTH"}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        let said = String::from_utf8_lossy(&refused.body);
        assert!(said.contains("acme") && said.contains("beta"), "{said}");
        let text = std::fs::read_to_string(dir.path().join(secrets::SECRETS_FILE)).expect("reads");
        assert!(text.contains("NS_TEST_ADMIN_BOTH"), "still there: {text}");

        // The one only the process names is removable as it always was.
        let removed = route(
            &admin,
            &request(
                "POST",
                "/api/secret/remove",
                Some("the-token"),
                r#"{"name":"NS_TEST_ADMIN_HOUSE"}"#,
            ),
        )
        .await;
        assert_eq!(removed.status, 200);
        std::env::remove_var("NS_TEST_ADMIN_BOTH");
        std::env::remove_var("NS_TEST_ADMIN_HOUSE");
    }

    /// T2.2. The config layer always allowed a company its own model; only
    /// the page did not offer it. This is that gap closed, through the
    /// route that would refuse a path the schema does not own.
    #[tokio::test]
    async fn a_company_can_be_given_its_own_model_and_its_own_key() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\nemitter = { model = \"house/model\" }\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;

        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"company":"acme","values":{"llm.provider":"groq",
                    "llm.api_key_env":"NS_LLM_API_KEY_ACME",
                    "llm.emitter.model":"theirs/model"}}"#,
            ),
        )
        .await;
        assert_eq!(
            saved.status,
            200,
            "{}",
            String::from_utf8_lossy(&saved.body)
        );

        let text = std::fs::read_to_string(dir.path().join("tenants").join("acme.toml"))
            .expect("the overlay");
        assert!(text.contains("theirs/model"), "{text}");
        assert!(text.contains("NS_LLM_API_KEY_ACME"), "{text}");

        // And the list says it is theirs rather than the house's.
        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        let acme = &answered["summaries"][0];
        assert_eq!(acme["id"], "acme");
        assert_eq!(acme["model"], "theirs/model");
        assert_eq!(acme["own_model"], true);
        // Its provider key, not set yet. Under `shared` (the default) its
        // signing key is read by nothing, so it is neither missing nor a way in.
        assert_eq!(acme["missing"], 1, "{acme}");
        assert_eq!(acme["reach"], serde_json::json!([]));
    }

    /// UI-2, the other half: under `jwt` the signing key is how the company
    /// is reached, so a missing one counts.
    #[tokio::test]
    async fn under_jwt_a_company_s_signing_key_counts_and_reaches_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\nemitter = { model = \"house/model\" }\n\
             [serve]\nauth = \"jwt\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        let created = route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;
        assert_eq!(created.status, 200);
        let saved = save(
            &admin,
            r#"{"company":"acme","values":{"llm.provider":"groq",
                "llm.api_key_env":"NS_LLM_API_KEY_ACME","llm.emitter.model":"theirs/model"}}"#,
        )
        .await;
        assert_eq!(saved.status, 200, "{}", body_text(&saved));

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        assert_eq!(answered["auth"], "jwt");
        let acme = &answered["summaries"][0];
        assert_eq!(acme["missing"], 2, "{acme}");
        assert_eq!(acme["reach"], serde_json::json!(["a token it signs"]));
    }

    /// UI-2. A Bot field is the company's: with a company chosen it writes
    /// that company's file, and with no company at all it writes config.toml,
    /// the process then being the one company.
    #[tokio::test]
    async fn a_bot_field_saves_to_the_company_file_or_without_one_to_config() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("personas")).expect("personas");
        std::fs::write(
            dir.path().join("personas").join("house.md"),
            "The house bot.",
        )
        .expect("a persona");
        let admin = admin(dir.path());
        // library.persona is only ever the company's (no process twin), so
        // this is the company-owned field landing in config.toml.
        let alone = save(&admin, r#"{"values":{"library.persona":"house"}}"#).await;
        assert_eq!(alone.status, 200, "{}", body_text(&alone));
        let config = std::fs::read_to_string(dir.path().join("config.toml")).expect("config");
        assert!(config.contains("house"), "{config}");

        route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;
        let theirs = save(
            &admin,
            r#"{"company":"acme","values":{"library.persona":"house",
                "persona.text":"acme's bot"}}"#,
        )
        .await;
        assert_eq!(theirs.status, 200, "{}", body_text(&theirs));
        let overlay = std::fs::read_to_string(dir.path().join("tenants").join("acme.toml"))
            .expect("the overlay");
        assert!(overlay.contains("house"), "{overlay}");
        assert!(overlay.contains("acme's bot"), "{overlay}");
        let config = std::fs::read_to_string(dir.path().join("config.toml")).expect("config");
        assert!(!config.contains("acme's bot"), "{config}");
    }

    /// UI-2. With companies, config.toml is every company's base: a field
    /// that is each company's own is refused there, so a page that forgot the
    /// company cannot hand one account to all of them. A process field is
    /// refused in a company's file the same way.
    #[tokio::test]
    async fn each_file_takes_only_its_owner_s_fields() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;
        for body in [
            r#"{"values":{"whatsapp.phone_number_id":"123"}}"#,
            r#"{"values":{"auth.signing_key_envs":["NS_EVERYONE"]}}"#,
            r#"{"company":"acme","values":{"serve.auth":"jwt"}}"#,
            r#"{"company":"acme","values":{"engine.worker_slots":"2"}}"#,
        ] {
            let refused = save(&admin, body).await;
            assert_eq!(refused.status, 400, "{body}");
        }
        let config = std::fs::read_to_string(dir.path().join("config.toml")).unwrap_or_default();
        assert!(!config.contains("123"), "{config}");
        // The process's defaults still save without a company.
        let defaults = save(&admin, r#"{"values":{"persona.text":"house bot"}}"#).await;
        assert_eq!(defaults.status, 200, "{}", body_text(&defaults));
    }

    /// UI-2. `ns-app serve` refuses more than one company under `shared`:
    /// the second "Add company" says so, the first does not, and `jwt` is
    /// quiet. The switch the page offers is a save that goes through.
    #[tokio::test]
    async fn a_second_company_under_shared_is_warned_about() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let add = |id: &'static str| {
            let admin = Arc::clone(&admin);
            async move {
                let body = format!(r#"{{"id":"{id}"}}"#);
                let answered = route(
                    &admin,
                    &request("POST", "/api/company", Some("the-token"), &body),
                )
                .await;
                assert_eq!(answered.status, 200, "{}", body_text(&answered));
                serde_json::from_slice::<serde_json::Value>(&answered.body).expect("json")
            }
        };
        let first = add("acme").await;
        assert!(first["warning"].is_null(), "{first}");
        let second = add("beta").await;
        let warning = second["warning"].as_str().expect("a warning");
        assert!(warning.contains("refuse"), "{warning}");
        assert!(warning.contains("jwt"), "{warning}");

        let switched = save(&admin, r#"{"values":{"serve.auth":"jwt"}}"#).await;
        assert_eq!(switched.status, 200, "{}", body_text(&switched));
        let third = add("gamma").await;
        assert!(third["warning"].is_null(), "{third}");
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
        crate::tenant::load_bots(&text, dir.path()).expect("loads with two flows in the folder");
    }

    /// A company that asks for nothing of its own runs the process's model,
    /// and the row says so rather than making it look chosen.
    #[tokio::test]
    async fn a_company_without_its_own_model_shows_the_process_one_as_inherited() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\nemitter = { model = \"house/model\" }\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        let acme = &answered["summaries"][0];
        assert_eq!(acme["model"], "house/model");
        assert_eq!(acme["own_model"], false, "{acme}");
    }

    /// An overlay the loader refuses is reported as refused, rather than
    /// shown with a plausible model it will never run. The page and startup
    /// disagreeing is the failure this whole module exists to avoid.
    #[tokio::test]
    async fn a_company_whose_overlay_the_loader_refuses_says_so() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\nemitter = { model = \"house/model\" }\n",
        )
        .expect("the config");
        std::fs::create_dir_all(dir.path().join("tenants")).expect("tenants");
        // `http` is process-owned: a company that could move the endpoint
        // could take another company's callers.
        std::fs::write(
            dir.path().join("tenants").join("acme.toml"),
            "[http]\nlisten = \"0.0.0.0:9\"\n",
        )
        .expect("the overlay");
        let admin = admin(dir.path());

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        let acme = &answered["summaries"][0];
        assert!(acme["problem"].is_string(), "{acme}");
        assert!(
            acme["problem"].as_str().expect("text").contains("http"),
            "{acme}"
        );
        assert_eq!(acme["reach"], serde_json::json!([]));
    }

    /// T4.1. A group is a name and a set of modules, written into the
    /// company's own overlay and read back from it.
    #[tokio::test]
    async fn a_group_is_stored_on_the_company_and_read_back() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        let admin = admin(dir.path());
        route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;

        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/group",
                Some("the-token"),
                r#"{"company":"acme","name":"agents","modules":["orders","stock"]}"#,
            ),
        )
        .await;
        assert_eq!(
            saved.status,
            200,
            "{}",
            String::from_utf8_lossy(&saved.body)
        );

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        assert_eq!(
            answered["groups"]["acme"]["agents"],
            serde_json::json!(["orders", "stock"])
        );

        // A group that reaches nothing is a real thing to say, so an empty
        // set is written rather than collapsing into a removal.
        route(
            &admin,
            &request(
                "POST",
                "/api/group",
                Some("the-token"),
                r#"{"company":"acme","name":"agents","modules":[]}"#,
            ),
        )
        .await;
        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        assert_eq!(answered["groups"]["acme"]["agents"], serde_json::json!([]));

        // And removing takes it out.
        route(
            &admin,
            &request(
                "POST",
                "/api/group",
                Some("the-token"),
                r#"{"company":"acme","name":"agents","remove":true}"#,
            ),
        )
        .await;
        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        assert_eq!(answered["groups"]["acme"], serde_json::json!({}));
    }

    /// The groups route is the one place that writes outside the schema's
    /// allowlist, so it keeps the property the allowlist exists for by
    /// hand: under `groups.` and nowhere else.
    #[tokio::test]
    async fn a_group_name_cannot_walk_out_of_its_table() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;
        for bad in ["serve.listen", "../x", "has space", ""] {
            let body = serde_json::json!({ "company": "acme", "name": bad, "modules": [] });
            let refused = route(
                &admin,
                &request("POST", "/api/group", Some("the-token"), &body.to_string()),
            )
            .await;
            assert_eq!(refused.status, 400, "{bad:?} was accepted");
        }
        // And a company that does not exist is not a file to create.
        let body = r#"{"company":"nobody","name":"agents","modules":[]}"#;
        let refused = route(
            &admin,
            &request("POST", "/api/group", Some("the-token"), body),
        )
        .await;
        assert_eq!(refused.status, 400);
    }

    /// T3.4 / H4, through the routes: a persona two companies name comes
    /// back carrying both, so the page can say so before the save.
    #[tokio::test]
    async fn a_shared_persona_reports_every_company_it_reaches() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        std::fs::create_dir_all(dir.path().join("tenants")).expect("tenants");
        for (id, extra) in [("acme", ""), ("beta", "[persona]\ntext = \"ours\"\n")] {
            std::fs::write(
                dir.path().join("tenants").join(format!("{id}.toml")),
                format!("[library]\npersona = \"support-brief\"\n{extra}"),
            )
            .expect("the overlay");
        }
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
        let admin = admin(dir.path());
        route(
            &admin,
            &request(
                "POST",
                "/api/company",
                Some("the-token"),
                r#"{"id":"acme"}"#,
            ),
        )
        .await;

        for body in [
            r#"{"company":"acme","values":{"library.persona":"../../../secrets"}}"#,
            r#"{"company":"acme","values":{"library.modules":["ok","../escape"]}}"#,
        ] {
            let refused = route(
                &admin,
                &request("POST", "/api/settings", Some("the-token"), body),
            )
            .await;
            assert_eq!(refused.status, 400, "{body}");
        }
        let text = std::fs::read_to_string(dir.path().join("tenants").join("acme.toml"))
            .expect("the overlay");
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

    /// A company whose overlay is not a configuration at all still gets a
    /// row. It is the one somebody has to open and fix, and a list built
    /// only from the overlays that loaded would leave it with nothing to
    /// click and no hint that it exists.
    #[tokio::test]
    async fn a_company_whose_overlay_does_not_parse_still_has_a_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\n",
        )
        .expect("the config");
        std::fs::create_dir_all(dir.path().join("tenants")).expect("tenants");
        // Valid TOML, and not a configuration.
        std::fs::write(
            dir.path().join("tenants").join("beta.toml"),
            "[llm]\nprovider = 5\n",
        )
        .expect("the overlay");
        let admin = admin(dir.path());

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        let rows = answered["summaries"].as_array().expect("summaries");
        assert_eq!(
            rows.len(),
            1,
            "the broken company still has a row: {rows:?}"
        );
        assert_eq!(rows[0]["id"], "beta");
        assert!(rows[0]["problem"].is_string(), "{}", rows[0]);
    }

    /// A company that names a provider and no model runs that provider's
    /// default, which is not the process's model. Calling it inherited
    /// would print a caption naming a model the process does not run.
    #[tokio::test]
    async fn a_company_that_names_only_a_provider_is_not_called_inherited() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"openrouter\"\n",
        )
        .expect("the config");
        std::fs::create_dir_all(dir.path().join("tenants")).expect("tenants");
        std::fs::write(
            dir.path().join("tenants").join("acme.toml"),
            "[llm]\nprovider = \"mistral\"\n",
        )
        .expect("the overlay");
        let admin = admin(dir.path());

        let state = route(&admin, &request("GET", "/api/state", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&state.body).expect("json");
        let acme = &answered["summaries"][0];
        assert_eq!(acme["model"], "mistral-small-latest");
        assert_eq!(acme["own_model"], true, "{acme}");
    }

    /// T2.4 / H3. The id is the first segment of every session id the
    /// company has and the name of its store file. Neither follows a
    /// rename, so there is no rename — and a caller that looks for one is
    /// told why rather than given a 404 to guess at.
    #[tokio::test]
    async fn a_company_cannot_be_renamed_and_the_refusal_says_why() {
        let dir = tempfile::tempdir().expect("tempdir");
        let admin = admin(dir.path());
        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/company/rename",
                Some("the-token"),
                r#"{"id":"acme","to":"acme-gmbh"}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        let said = String::from_utf8_lossy(&refused.body);
        assert!(said.contains("session id"), "{said}");
        assert!(said.contains("store file"), "{said}");
        // Not a setting either, so it cannot arrive through a save.
        assert!(schema::field_of(schema::Owner::Company, "id").is_none());
    }

    /// A key minted before the company that will use it is still in the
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

    /// UI-4. The survey resolves `[datastore]` the way the runtime does, so its keys are labelled
    /// as used: the process's with no company, and a company's from its file laid over config.toml.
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
        assert_eq!(search["process"], true, "{search}");
        let shop = vault_entry(&answered, "NS_TEST_ADMIN_SHOP_KEY");
        assert_eq!(
            shop["referenced_by"][0]["path"], "datastore.source.key_env",
            "{shop}"
        );

        // With a company, the base section is that company's, and its own key wins.
        std::fs::create_dir_all(dir.path().join("tenants")).expect("tenants");
        std::fs::write(
            dir.path().join("tenants").join("acme.toml"),
            "[store]\npath = \"ns-acme.sqlite\"\n[datastore]\nkey_env = \"NS_TEST_ADMIN_ACME_SEARCH\"\n",
        )
        .expect("the overlay");
        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        let answered: serde_json::Value = serde_json::from_slice(&vault.body).expect("json");
        let theirs = vault_entry(&answered, "NS_TEST_ADMIN_ACME_SEARCH");
        assert_eq!(theirs["companies"], serde_json::json!(["acme"]), "{theirs}");
        assert_eq!(
            theirs["used_for"],
            serde_json::json!(["acme's product search key"]),
            "{theirs}"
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

    /// UI-4. The router, pointer and recall are a company's and go to its file; `[models]` is the
    /// process's and a company file never takes it.
    #[tokio::test]
    async fn router_pointer_and_recall_save_to_the_company_file_and_models_does_not() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        std::fs::create_dir_all(dir.path().join("tenants")).expect("tenants");
        std::fs::write(
            dir.path().join("tenants").join("acme.toml"),
            "[store]\npath = \"ns-acme.sqlite\"\n",
        )
        .expect("the overlay");
        let admin = admin(dir.path());

        let saved = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"company":"acme","values":{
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
        let theirs =
            std::fs::read_to_string(dir.path().join("tenants").join("acme.toml")).expect("reads");
        assert!(theirs.contains("addr = \"127.0.0.1:7373\""), "{theirs}");
        assert!(theirs.contains("coarse_k = 12"), "{theirs}");
        let base = std::fs::read_to_string(dir.path().join("config.toml")).expect("reads");
        assert!(!base.contains("pointer"), "{base}");

        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"company":"acme","values":{"models.enabled":true}}"#,
            ),
        )
        .await;
        assert_eq!(refused.status, 400);
        let refused = route(
            &admin,
            &request(
                "POST",
                "/api/settings",
                Some("the-token"),
                r#"{"values":{"router.enabled":false}}"#,
            ),
        )
        .await;
        assert_eq!(
            refused.status, 400,
            "with a company, config.toml does not take a company's field"
        );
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
        assert_eq!(jev["shared"], false, "{jev}");
    }

    /// The test chat reading a key a company names does not make that key shared: the line is a
    /// listing, not an owner.
    #[tokio::test]
    async fn the_test_chat_line_does_not_make_a_company_key_shared() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(
            dir.path().join("config.toml"),
            "[llm]\nprovider = \"ollama\"\n",
        )
        .expect("the config");
        std::fs::create_dir_all(dir.path().join("tenants")).expect("tenants");
        std::fs::write(
            dir.path().join("tenants").join("acme.toml"),
            "[store]\npath = \"ns-acme.sqlite\"\n\
             [llm]\nprovider = \"openrouter\"\napi_key_env = \"OPENROUTER_API_KEY\"\n",
        )
        .expect("the overlay");
        let admin = admin(dir.path());

        let vault = route(&admin, &request("GET", "/api/vault", Some("the-token"), "")).await;
        let answered: serde_json::Value =
            serde_json::from_slice(&vault.body).expect("the vault is json");
        let entries = answered["entries"].as_array().expect("entries");
        let key = entries
            .iter()
            .find(|e| e["name"] == "OPENROUTER_API_KEY")
            .expect("the key");
        assert_eq!(key["companies"], serde_json::json!(["acme"]), "{key}");
        assert_eq!(key["process"], false, "{key}");
        assert_eq!(key["shared"], false, "{key}");
        assert!(
            key["used_for"]
                .as_array()
                .is_some_and(|u| u.iter().any(|w| w == "test chat classifier (Jev)")),
            "{key}"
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

    #[test]
    fn a_directory_that_is_not_a_repository_gets_no_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        keep_secrets_out_of_git(dir.path());
        assert!(!dir.path().join(".gitignore").exists());
    }
}
