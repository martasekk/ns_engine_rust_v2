//! One bot's config in, one `Engine` out.
//!
//! Plan D2: everything that varies per bot is already a
//! field of `EngineConfig` or a slot of `HarnessParts`, so the factory is
//! not a design — it is the assembly that used to be inlined in `main`,
//! lifted out unchanged so a second caller can run it. The only difference
//! is the failure mode: the factory returns a `StartupError` rather than
//! exiting, and the caller decides (`serve` stops the start, naming the
//! bot, while the port is still its own).

use crate::bots::BotConfig;
use crate::config::{AppConfig, AuthMode, Role, RoleTarget, ServeSection};
use crate::env_override;
use nscore::{Channel, HarnessBuilder, SessionId, Tool};
use nsengine::store::NoopConsolidator;
use nsengine::turn::{Engine, EngineConfig};
use nsidentity::{Hello, Hs256Verifier, IdentityResolver, SharedTokenResolver, SigningKeys};
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;

pub(crate) type RulesHandle = Arc<nsengine::arc_swap::ArcSwap<nscore::LearnedRules>>;

/// What the engine is being built for. Today's `serve: bool`, named: the
/// three places it is consulted are the channel, the fact scope and the
/// closing banner.
pub(crate) enum Mode {
    /// The interactive CLI: stdin plus the desktop's compose box, one
    /// `global` fact scope, the session id this run was given.
    Cli { session: String },
    /// `ns-app serve`: the caller's already-bound channel and the address it
    /// landed on, a fact scope per session. The listener belongs to the
    /// caller because one socket feeds every bot in the process, and a
    /// factory that bound one for itself could only ever build one engine
    /// (plan A1). The store is the caller's for the same reason: every bot
    /// in the process writes to one `[store]`, opened once (S3).
    Serve {
        channel: Arc<dyn Channel>,
        addr: SocketAddr,
        store: Arc<dyn nscore::MemoryStore>,
    },
}

/// A startup the bot refused, with the text `main` used to print before
/// exiting on it. Every variant is exit code 1; `code` exists so a caller
/// never has to remember that.
#[derive(Debug)]
pub(crate) enum StartupError {
    /// A semantic error in `config.toml` — an unknown provider, an
    /// unparseable knob, a shape that would not resolve.
    Config(String),
    /// A `[llm]` fact the whole process reads: the schema profile and the
    /// capability tier. Printed bare, as it always was.
    Llm(String),
    /// `learned.toml` would not load. Fatal, because the evolution pass
    /// would otherwise propose against the wrong base.
    Rules {
        path: String,
        detail: String,
    },
    /// `[store] path` would not open as the SQLite store.
    Store {
        path: String,
        detail: String,
    },
    /// A configured desktop with no token, which is a config error rather
    /// than the warning an unreachable desktop gets.
    MissingPointerToken {
        env: String,
        addr: String,
    },
    MissingApiKey {
        env: String,
        role: String,
    },
    MissingServeToken {
        env: String,
    },
    /// Plan A6: `auth = "jwt"` with nothing to verify against — either
    /// `[auth] signing_key_envs` names no variable, or one it names is not
    /// exported. Refused by name rather than started with an empty key
    /// table, which would refuse every client instead. `bots` lists the
    /// web bots that needed the keys.
    MissingSigningKeys {
        bots: String,
        env: String,
    },
    /// Plan A6: the shared token proves the caller read an env var and
    /// nothing else, so it is loopback only. The channel refuses this at
    /// bind; saying it here names the config key rather than a socket.
    SharedAuthOffLoopback {
        listen: String,
    },
    /// Plan B9: one shared token cannot tell two bots apart, so more than
    /// one web bot under `auth = "shared"` could only ever route every client
    /// to whichever bot the token was said to stand for. Refused at startup
    /// rather than served as one bot wearing everybody's name.
    SharedAuthManyBots {
        bots: Vec<String>,
    },
    /// The listener would not bind.
    Serve(String),
    /// Assembly is a gate: a missing slot, a duplicated one, two tools
    /// claiming one name.
    Harness(String),
}

impl StartupError {
    pub(crate) fn code(&self) -> i32 {
        1
    }

    /// Print and exit exactly as the inlined assembly did. For `main` and
    /// `serve`'s startup, which own the process.
    pub(crate) fn exit(self) -> ! {
        eprintln!("{self}");
        std::process::exit(self.code())
    }
}

impl std::fmt::Display for StartupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(e) => write!(f, "config.toml: {e}"),
            Self::Llm(e) => write!(f, "{e}"),
            Self::Rules { path, detail } => write!(f, "{path}: {detail}"),
            Self::Store { path, detail } => write!(f, "store {path}: {detail}"),
            Self::MissingPointerToken { env, addr } => write!(
                f,
                "{env} is not set — [pointer] addr = {addr:?} needs the agent's token."
            ),
            Self::MissingApiKey { env, role } => write!(
                f,
                "{env} is not set — the {role} role needs a provider API key.\n\
                 export {env}=... , or switch to a local backend: NS_PROVIDER=ollama (ns-app providers)."
            ),
            Self::MissingServeToken { env } => write!(
                f,
                "{env} is not set — `ns-app serve` needs a token; every client presents it in \
                 its first line."
            ),
            Self::MissingSigningKeys { bots, env } => write!(
                f,
                "web bots {bots}: {env} is not set — [serve] auth = \"jwt\" verifies every \
                 token against the keys [auth] signing_key_envs names."
            ),
            Self::SharedAuthOffLoopback { listen } => write!(
                f,
                "refusing to serve on {listen:?} with [serve] auth = \"shared\": one token for \
                 everyone proves nothing, so it is loopback only — set auth = \"jwt\" to serve \
                 an address other machines can reach."
            ),
            Self::SharedAuthManyBots { bots } => write!(
                f,
                "{} web bots are configured ({}) with [serve] auth = \"shared\": one token for \
                 everyone cannot tell them apart, so every client would arrive as the same \
                 bot - set auth = \"jwt\", or web = false on all but one bot.",
                bots.len(),
                bots.join(", ")
            ),
            Self::Serve(e) => write!(f, "serve: {e}"),
            Self::Harness(e) => write!(f, "ns-harness: cannot assemble the harness: {e}"),
        }
    }
}

impl std::error::Error for StartupError {}

/// The resolver the listener decides identity with, for every bot this
/// process serves (plan A6; S3: one key set).
///
/// Only bots with `web = true` can be named by a client. Under JWT one key
/// set, read from the one shared `[auth]`, verifies every token, and a
/// token's `bot` claim names the bot; a well-signed token naming a bot that is not
/// in the web list is refused as an unknown bot. Shared auth is one token
/// that names one bot, so it serves exactly one web bot and refuses more,
/// naming them. With no web bot at all, in either mode, the verifier refuses
/// every token and no key is read: WhatsApp is the only way in.
pub(crate) fn serve_resolver(
    set: &[BotConfig],
) -> Result<Arc<dyn IdentityResolver<Hello>>, StartupError> {
    let Some(first) = set.first() else {
        // `serve` refuses an empty set before it reaches this.
        return Err(StartupError::Config("no bot to serve".into()));
    };
    let cfg = &first.app;
    let web: Vec<&BotConfig> = set.iter().filter(|t| t.web).collect();
    let Some(only) = web.first() else {
        return Ok(Arc::new(Hs256Verifier::refusing_all()));
    };
    match cfg.serve.auth {
        AuthMode::Shared if web.len() > 1 => Err(StartupError::SharedAuthManyBots {
            bots: web.iter().map(|t| t.id.clone()).collect(),
        }),
        AuthMode::Shared => {
            let Some(token) = cfg.serve.token() else {
                return Err(StartupError::MissingServeToken {
                    env: cfg.serve.token_env.clone(),
                });
            };
            // The resolver names the one web bot, so every shared-auth session
            // is `{that bot}/shared/...` and reaches only that bot's queue.
            Ok(Arc::new(SharedTokenResolver::new(token, only.id.clone())))
        }
        AuthMode::Jwt => {
            let names = web
                .iter()
                .map(|t| t.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let bots: BTreeSet<String> = web.iter().map(|t| t.id.clone()).collect();
            Ok(Arc::new(Hs256Verifier::new(
                signing_keys(cfg, &names)?,
                bots,
            )))
        }
    }
}

/// The signing material of the one shared `[auth]`, or the refusal that
/// names what is missing and the bots (`bots`) that needed it.
pub(crate) fn signing_keys(cfg: &AppConfig, bots: &str) -> Result<SigningKeys, StartupError> {
    if cfg.auth.signing_key_envs.is_empty() {
        return Err(StartupError::MissingSigningKeys {
            bots: bots.to_string(),
            env: "[auth] signing_key_envs".to_string(),
        });
    }
    let keys = cfg
        .auth
        .signing_keys()
        .map_err(|env| StartupError::MissingSigningKeys {
            bots: bots.to_string(),
            env,
        })?;
    let mut keys = keys.into_iter();
    let Some(current) = keys.next() else {
        return Err(StartupError::MissingSigningKeys {
            bots: bots.to_string(),
            env: "[auth] signing_key_envs".to_string(),
        });
    };
    Ok(SigningKeys {
        current,
        previous: keys.next(),
        iat_floor: cfg.auth.iat_floor,
    })
}

/// The webhook endpoints `serve` opens, and why the WhatsApp one is closed when it is.
pub(crate) struct Platforms {
    pub(crate) endpoints: Vec<Arc<nschannel_http::PlatformEndpoint>>,
    /// Set when bots list WhatsApp numbers but the account is not ready to answer them: the
    /// webhook stays closed, everything else serves, and this says what to finish (S5 review,
    /// owner: "it should serve even with it").
    pub(crate) whatsapp_closed: Option<String>,
}

/// The platforms this process answers webhooks for.
///
/// The endpoint is the process's - one URL, one verification token, one inbox
/// its messages wait in (the store's) - and so is the account: one `[whatsapp]`
/// section holds the secrets every number is answered with. What a bot owns
/// is its numbers (`whatsapp_numbers`). A delivery is routed by the business
/// number inside its own signed payload, so each number reaches the one bot
/// that lists it.
///
/// No bot with a number opens no endpoint. A number claimed twice is refused: that is a mistake
/// in the file. An account that is not finished yet (a secret or the verification token unset,
/// no verification variable named) is not: the endpoint stays closed, named in
/// [`Platforms::whatsapp_closed`], and every other way in serves. Before Meta has verified the
/// webhook it delivers nothing, so nothing is lost meanwhile; an account Meta already delivers
/// to gets 404s, logged and counted, until it is finished: serve's watch opens it then (WhatsApp
/// plan W4), and serve makes the closed endpoint itself.
///
/// `lookup` gives a variable's value, or `None` when it is unset: serve reads the three
/// WhatsApp keys through `secrets::current` (WhatsApp plan W2).
pub(crate) fn shard_platforms(
    set: &[BotConfig],
    http: &crate::config::HttpSection,
    inbox: Arc<dyn nscore::Inbox>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Platforms, StartupError> {
    // Every bot of the set is running: at start nothing is left out.
    let running: Vec<String> = set.iter().map(|b| b.id.clone()).collect();
    let open = match whatsapp_wanted(set, http, &running, lookup)? {
        Wanted::Open(open) => open,
        Wanted::Closed {
            why: WhyClosed::NoNumber,
        } => {
            return Ok(Platforms {
                endpoints: Vec::new(),
                whatsapp_closed: None,
            })
        }
        Wanted::Closed { why } => {
            return Ok(Platforms {
                endpoints: Vec::new(),
                whatsapp_closed: Some(why.to_string()),
            })
        }
    };
    // `[http] seen_path` is not read here: the inbox de-duplicates, and serve seeds it from that
    // file once (`serve::seed_from_seen_file`), so a message the file remembers is not run again.
    let endpoint = whatsapp_endpoint(inbox);
    endpoint.open_with(Arc::new(open.adapter()));
    Ok(Platforms {
        endpoints: vec![endpoint],
        whatsapp_closed: None,
    })
}

/// The process's one WhatsApp endpoint, closed and with no adapter, answering through the Graph
/// API (hazard 4c.1: a second endpoint would send each reply twice). Opening, closing and
/// replacing change what is inside it.
pub(crate) fn whatsapp_endpoint(
    inbox: Arc<dyn nscore::Inbox>,
) -> Arc<nschannel_http::PlatformEndpoint> {
    nschannel_http::PlatformEndpoint::new(
        nschannel_http::whatsapp::CHANNEL,
        Arc::new(nschannel_http::platform::ReqwestReplyTransport::new()),
        inbox,
    )
}

/// What `config.toml` and the keys want of the WhatsApp webhook (WhatsApp plan W3): the start
/// and a reload both ask [`whatsapp_wanted`], so they cannot disagree. Deliberately not `Debug`:
/// the account holds both secrets.
pub(crate) enum Wanted {
    Open(WhatsAppOpen),
    Closed { why: WhyClosed },
}

/// An account ready to answer: what the adapter is built from.
pub(crate) struct WhatsAppOpen {
    pub(crate) account: nschannel_http::whatsapp::Account,
    /// The numbers routed, each to a bot this process runs.
    pub(crate) numbers: Vec<nschannel_http::whatsapp::Number>,
    /// Numbers whose bot this process does not run (Q4): refused until a restart.
    pub(crate) left_out: Vec<nschannel_http::whatsapp::Number>,
    pub(crate) verify_token: String,
    pub(crate) graph_version: String,
}

impl WhatsAppOpen {
    /// The adapter for these numbers and keys.
    pub(crate) fn adapter(self) -> nschannel_http::whatsapp::WhatsApp {
        nschannel_http::whatsapp::WhatsApp::new(self.account, self.numbers, self.verify_token)
            .with_graph_version(self.graph_version)
    }
}

/// Why the WhatsApp webhook is closed. The texts are the ones serve printed before W3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum WhyClosed {
    /// No bot lists a number. At start this is no WhatsApp at all, not a closed webhook; on a
    /// reload it is the last number taken away (N9).
    NoNumber,
    /// `[whatsapp]` names a variable for a secret that is unset. `bot` is the first bot with a
    /// number, as the message always named one.
    SecretUnset { bot: String, env: String },
    /// `[http] listen` is empty.
    NoListen,
    /// `[http] whatsapp_verify_token_env` names no variable.
    NoVerifyName,
    /// The verification variable is named and unset.
    VerifyUnset { env: String },
}

impl std::fmt::Display for WhyClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoNumber => write!(f, "no bot lists a WhatsApp number"),
            Self::SecretUnset { bot, env } => write!(
                f,
                "bot {bot:?} answers WhatsApp but [whatsapp] names {env}, which is unset: an \
                 account whose secrets are missing would refuse every delivery Meta sent it"
            ),
            Self::NoListen => write!(
                f,
                "[http] listen is empty, so a platform has nowhere to deliver to"
            ),
            Self::NoVerifyName => write!(
                f,
                "[http] whatsapp_verify_token_env names no variable, and Meta does not deliver \
                 to an endpoint that cannot answer its verification"
            ),
            Self::VerifyUnset { env } => write!(
                f,
                "[http] whatsapp_verify_token_env names {env}, which is unset"
            ),
        }
    }
}

/// What the WhatsApp webhook should be, from a loaded bot set, `[http]`, the bots this process
/// runs and the keys as `lookup` gives them.
///
/// An `Err` is a file that is wrong (a number claimed twice, numbers with no `[whatsapp]`): the
/// start refuses it and a reload keeps what it has. An account not finished yet is
/// [`Wanted::Closed`], with the reason.
pub(crate) fn whatsapp_wanted(
    set: &[BotConfig],
    http: &crate::config::HttpSection,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Wanted, StartupError> {
    let closed = |why: WhyClosed| Ok(Wanted::Closed { why });
    let Some((account, numbers)) = whatsapp_account(set, lookup)? else {
        return closed(WhyClosed::NoNumber);
    };
    let account = match account {
        Ok(account) => account,
        Err(why) => return closed(why),
    };
    let graph_version = set
        .first()
        .and_then(|t| t.app.whatsapp.as_ref())
        .map(|w| w.graph_version.clone())
        .unwrap_or_else(crate::config::default_graph_version);
    if !http.enabled() {
        return closed(WhyClosed::NoListen);
    }
    let verify_env = http.whatsapp_verify_token_env.trim();
    if verify_env.is_empty() {
        return closed(WhyClosed::NoVerifyName);
    }
    let Some(verify_token) = lookup(verify_env)
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
    else {
        return closed(WhyClosed::VerifyUnset {
            env: verify_env.to_string(),
        });
    };
    let routes = nschannel_http::whatsapp::routes(numbers, running);
    Ok(Wanted::Open(WhatsAppOpen {
        account,
        numbers: routes.kept,
        left_out: routes.left_out,
        verify_token,
        graph_version,
    }))
}

/// What a reload does with a platform's webhook: WhatsApp's by default, Telegram's as
/// `Reload<TelegramWanted>`.
pub(crate) enum Reload<W = Wanted> {
    /// Open, replace or close as the files now say.
    Apply(W),
    /// The files do not load: keep what serve has, and say why once (hazard 4c.4).
    Keep { why: String },
}

/// The WhatsApp webhook as `config_text` (`config.toml` as it is now) and the keys want it, for a
/// process that runs the bots in `running` (WhatsApp plan W3; W4 calls it on a file change).
///
/// A config that does not load is not applied. One exception (N9): a file refused only because
/// `[whatsapp]` has no number left closes the webhook, since the owner took the number away.
#[cfg(test)] // serve reads both platforms at once, through `platforms_on_reload`
pub(crate) fn whatsapp_on_reload(
    config_text: &str,
    root: &std::path::Path,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Reload {
    platforms_on_reload(config_text, root, running, lookup).whatsapp
}

/// The account (or why it is not ready) and the numbers, each with the bot that lists it.
type WhatsAppSetup = (
    Result<nschannel_http::whatsapp::Account, WhyClosed>,
    Vec<nschannel_http::whatsapp::Number>,
);

/// The deployment's one WhatsApp account, from the shared `[whatsapp]` secrets
/// (`set[0]`'s copy: every bot parses the same config.toml), and each number a
/// bot lists, routed to that bot. `None` when no bot lists a number. The account is `Err` with
/// the reason when a secret it needs is unset; the numbers are checked either way.
fn whatsapp_account(
    set: &[BotConfig],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<WhatsAppSetup>, StartupError> {
    let Some(first) = set.iter().find(|t| !t.whatsapp_numbers.is_empty()) else {
        return Ok(None);
    };
    let Some(cfg) = set.first().and_then(|t| t.app.whatsapp.as_ref()) else {
        return Err(StartupError::Config(format!(
            "bot {:?} lists whatsapp_numbers but there is no [whatsapp] section to take the \
             account's secrets from",
            first.id
        )));
    };
    let mut numbers: Vec<nschannel_http::whatsapp::Number> = Vec::new();
    for bot in set {
        for number in &bot.whatsapp_numbers {
            // Two bots on one business number would each receive the other's
            // customers. `load_bots` refuses it already; refused here too, with
            // both named, so no set reaches the adapter with it.
            if let Some(other) = numbers.iter().find(|n| &n.phone_number_id == number) {
                return Err(StartupError::Config(format!(
                    "bots {:?} and {:?} both claim WhatsApp number {number}: a delivery for it \
                     could only be given to one of them",
                    other.bot, bot.id
                )));
            }
            numbers.push(nschannel_http::whatsapp::Number {
                phone_number_id: number.clone(),
                bot: bot.id.clone(),
            });
        }
    }
    let secret = |env: &str| -> Result<String, WhyClosed> {
        lookup(env)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| WhyClosed::SecretUnset {
                bot: first.id.clone(),
                env: env.to_string(),
            })
    };
    let account = (|| {
        Ok(nschannel_http::whatsapp::Account {
            access_token: secret(&cfg.access_token_env)?,
            app_secret: secret(&cfg.app_secret_env)?,
        })
    })();
    Ok(Some((account, numbers)))
}

/// What `config.toml` and the keys want of the Telegram webhook (Telegram plan T3): the start
/// and a reload both ask [`telegram_wanted`]. Deliberately not `Debug`: it holds the tokens.
pub(crate) enum TelegramWanted {
    Open(TelegramOpen),
    Closed { why: TelegramClosed },
}

/// The Telegram bots ready to answer, and where Telegram is to deliver.
pub(crate) struct TelegramOpen {
    /// Every running bot whose token is set.
    pub(crate) bots: Vec<nschannel_http::telegram::TelegramBot>,
    /// Running bots that name a variable which is unset: `(bot, variable)`. Not answered until
    /// it is set.
    pub(crate) unset: Vec<(String, String)>,
    /// Bots that name a token but that this process does not run (as WhatsApp's Q4): left out
    /// until a restart.
    pub(crate) left_out: Vec<String>,
    /// `<public_url>/hooks/telegram`.
    pub(crate) webhook_url: String,
    pub(crate) api_base: String,
}

impl TelegramOpen {
    /// The adapter for these bots.
    pub(crate) fn adapter(&self) -> nschannel_http::telegram::Telegram {
        nschannel_http::telegram::Telegram::new(self.bots.clone())
            .with_api_base(self.api_base.clone())
    }
}

/// Why the Telegram webhook is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TelegramClosed {
    /// No running bot names a Telegram token. At start this is no Telegram at all.
    NoBot,
    /// `[http] listen` is empty.
    NoListen,
    /// `[http] public_url` is empty, so Telegram cannot be told where to deliver.
    NoPublicUrl,
    /// `[http] public_url` is one Telegram does not deliver to.
    PublicUrl { url: String, why: &'static str },
    /// Every token the bots name is unset.
    NoTokenSet { envs: Vec<String> },
}

impl std::fmt::Display for TelegramClosed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoBot => write!(f, "no bot names a Telegram token"),
            Self::NoListen => write!(
                f,
                "[http] listen is empty, so Telegram has nowhere to deliver to"
            ),
            Self::NoPublicUrl => write!(
                f,
                "[http] public_url is empty, so Telegram cannot be told where to deliver"
            ),
            Self::PublicUrl { url, why } => write!(f, "[http] public_url {url:?}: {why}"),
            Self::NoTokenSet { envs } => write!(
                f,
                "{} {} unset",
                envs.join(", "),
                if envs.len() == 1 { "is" } else { "are" }
            ),
        }
    }
}

/// Where Telegram is told to deliver: `<public_url>/hooks/telegram`. Telegram delivers only over
/// HTTPS, and only to port 443, 80, 88 or 8443 (Bot API, `setWebhook`).
fn telegram_webhook_url(public_url: &str) -> Result<String, TelegramClosed> {
    let url = public_url.trim();
    if url.is_empty() {
        return Err(TelegramClosed::NoPublicUrl);
    }
    let refused = |why| {
        Err(TelegramClosed::PublicUrl {
            url: url.to_string(),
            why,
        })
    };
    let Some(rest) = url.strip_prefix("https://") else {
        return refused("Telegram delivers only over https://");
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    // After an IPv6 literal's `]`, or the whole authority.
    let host_end = authority.rfind(']').map_or(0, |at| at + 1);
    if let Some((_, port)) = authority[host_end..].rsplit_once(':') {
        if !matches!(port, "443" | "80" | "88" | "8443") {
            return refused("Telegram delivers only to port 443, 80, 88 or 8443");
        }
    }
    if authority[..host_end.max(authority.find(':').unwrap_or(authority.len()))].is_empty() {
        return refused("it names no host");
    }
    Ok(format!(
        "{}/hooks/{}",
        url.trim_end_matches('/'),
        nschannel_http::telegram::CHANNEL
    ))
}

/// What the Telegram webhook should be, from a loaded bot set, `[http]`, the bots this process
/// runs and the keys as `lookup` gives them.
///
/// An `Err` is two variables holding one token, so one Telegram bot would answer as two: the
/// start refuses it and a reload keeps what it has. Unset tokens close only their bots.
pub(crate) fn telegram_wanted(
    set: &[BotConfig],
    http: &crate::config::HttpSection,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<TelegramWanted, StartupError> {
    let closed = |why| Ok(TelegramWanted::Closed { why });
    let named: Vec<(&BotConfig, &str)> = set
        .iter()
        .filter_map(|b| b.telegram_token_env.as_deref().map(|env| (b, env)))
        .collect();
    let left_out: Vec<String> = named
        .iter()
        .filter(|(b, _)| !running.contains(&b.id))
        .map(|(b, _)| b.id.clone())
        .collect();
    let named: Vec<(&BotConfig, &str)> = named
        .into_iter()
        .filter(|(b, _)| running.contains(&b.id))
        .collect();
    if named.is_empty() {
        return closed(TelegramClosed::NoBot);
    }
    let mut bots: Vec<(nschannel_http::telegram::TelegramBot, &str)> = Vec::new();
    let mut unset = Vec::new();
    for (bot, env) in &named {
        let Some(token) = lookup(env)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
        else {
            unset.push((bot.id.clone(), (*env).to_string()));
            continue;
        };
        if let Some((other, other_env)) = bots.iter().find(|(b, _)| b.token == token) {
            return Err(StartupError::Config(format!(
                "bots {:?} and {:?} hold the same Telegram token ({other_env} and {env}): one \
                 Telegram bot would answer as both",
                other.bot, bot.id
            )));
        }
        bots.push((
            nschannel_http::telegram::TelegramBot {
                bot: bot.id.clone(),
                token,
            },
            env,
        ));
    }
    if !http.enabled() {
        return closed(TelegramClosed::NoListen);
    }
    let webhook_url = match telegram_webhook_url(&http.public_url) {
        Ok(url) => url,
        Err(why) => return closed(why),
    };
    if bots.is_empty() {
        return closed(TelegramClosed::NoTokenSet {
            envs: unset.into_iter().map(|(_, env)| env).collect(),
        });
    }
    let api_base = set
        .first()
        .and_then(|b| b.app.telegram.as_ref())
        .map(|t| t.api_base.clone())
        .unwrap_or_else(crate::config::default_telegram_api_base);
    Ok(TelegramWanted::Open(TelegramOpen {
        bots: bots.into_iter().map(|(b, _)| b).collect(),
        unset,
        left_out,
        webhook_url,
        api_base,
    }))
}

/// The Telegram webhook as `config_text` and the keys want it, for a process that runs the bots
/// in `running` (Telegram plan T3; the watch calls it on a file change). A config that does not
/// load is kept, `[whatsapp]` with no number included: the file is refused as a whole.
#[cfg(test)] // serve reads both platforms at once, through `platforms_on_reload`
pub(crate) fn telegram_on_reload(
    config_text: &str,
    root: &std::path::Path,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Reload<TelegramWanted> {
    platforms_on_reload(config_text, root, running, lookup).telegram
}

/// What a reload does with each platform's webhook.
pub(crate) struct Reloads {
    pub(crate) whatsapp: Reload,
    pub(crate) telegram: Reload<TelegramWanted>,
}

/// Both webhooks as `config_text` (`config.toml` as it is now) and the keys want them, for a
/// process that runs the bots in `running`, from one load of the bots (Telegram plan 3e; the
/// watch calls it on a file change).
///
/// A config that does not load keeps both as they are, said by each. One exception, WhatsApp
/// plan W3: `[whatsapp]` left with no number closes WhatsApp, and Telegram is kept, because the
/// file as a whole did not load.
pub(crate) fn platforms_on_reload(
    config_text: &str,
    root: &std::path::Path,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Reloads {
    let keep = |why: String| Reloads {
        whatsapp: Reload::Keep { why: why.clone() },
        telegram: Reload::Keep { why },
    };
    let set = match crate::bots::load_bots(config_text, root) {
        Ok(set) => set,
        Err(e @ crate::bots::BotError::WhatsAppWithoutNumber) => {
            return Reloads {
                whatsapp: Reload::Apply(Wanted::Closed {
                    why: WhyClosed::NoNumber,
                }),
                telegram: Reload::Keep { why: e.to_string() },
            }
        }
        Err(e) => return keep(e.to_string()),
    };
    let Some(first) = set.first() else {
        // `load_bots` always yields at least the bot `local`.
        return keep("config.toml configures no bot".to_string());
    };
    let http = &first.app.http;
    Reloads {
        whatsapp: match whatsapp_wanted(&set, http, running, lookup) {
            Ok(wanted) => Reload::Apply(wanted),
            Err(e) => Reload::Keep { why: e.to_string() },
        },
        telegram: match telegram_wanted(&set, http, running, lookup) {
            Ok(wanted) => Reload::Apply(wanted),
            Err(e) => Reload::Keep { why: e.to_string() },
        },
    }
}

/// The process's one Telegram endpoint, closed and with no adapter, answering through the Bot
/// API (Telegram plan T4). As WhatsApp's: opening, closing and replacing change what is inside it.
pub(crate) fn telegram_endpoint(
    inbox: Arc<dyn nscore::Inbox>,
) -> Arc<nschannel_http::PlatformEndpoint> {
    nschannel_http::PlatformEndpoint::new(
        nschannel_http::telegram::CHANNEL,
        Arc::new(nschannel_http::platform::ReqwestReplyTransport::new()),
        inbox,
    )
}

/// The variables WhatsApp's keys are read from: `[whatsapp]`'s access token and app secret, and
/// `[http]`'s verification token. Empty when no bot lists a number.
pub(crate) fn whatsapp_key_names(
    set: &[BotConfig],
    http: &crate::config::HttpSection,
) -> Vec<String> {
    if set.iter().all(|t| t.whatsapp_numbers.is_empty()) {
        return Vec::new();
    }
    let account = set.first().and_then(|t| t.app.whatsapp.as_ref());
    [
        account.map(|w| w.access_token_env.as_str()),
        account.map(|w| w.app_secret_env.as_str()),
        Some(http.whatsapp_verify_token_env.as_str()),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|name| !name.is_empty())
    .map(str::to_string)
    .collect()
}

/// Plan A6: shared auth on an address other machines can reach, refused
/// before the port is taken.
///
/// The channel refuses the same thing at bind
/// (`BindError::SharedAuthOffLoopback`); doing it here means the operator is
/// told which config key to change rather than which socket failed, and the
/// port is still free when they are told. `allow_remote` does not buy it:
/// that knob means "I meant this address", not "one token is enough".
pub(crate) async fn check_serve_address(cfg: &ServeSection) -> Result<(), StartupError> {
    if cfg.auth != AuthMode::Shared {
        return Ok(());
    }
    // A name that will not resolve is the listener's own error to report,
    // with the words it has always used.
    let Ok(addrs) = tokio::net::lookup_host(&cfg.listen).await else {
        return Ok(());
    };
    for addr in addrs {
        if !addr.ip().is_loopback() {
            return Err(StartupError::SharedAuthOffLoopback {
                listen: cfg.listen.clone(),
            });
        }
    }
    Ok(())
}

/// One bot, built: the engine and the two things running it takes.
///
/// `Engine::run` consumes the engine, and `config`/`parts` are the engine's
/// own, so an `Arc<Engine>` can be neither run nor asked for its channel or
/// its slot count. `serve`, holding one engine per bot, needs all
/// three, and the factory is where all three are already in hand, so it
/// hands them back rather than the engine exporting its internals for two
/// scalars (plan B2). The caller builds `Dispatcher::new(engine, channel,
/// worker_slots)`, which is what `Engine::run` built for itself.
pub(crate) struct BuiltBot {
    pub engine: Arc<Engine>,
    pub channel: Arc<dyn Channel>,
    pub worker_slots: usize,
}

/// One bot's config and one mode in, one running-ready `Engine` out.
///
/// The order of construction is load-bearing and is the order `main` used:
/// every semantic check the chat path needs happens before anything is
/// dialled, and the three startup banners print between `Engine::new` and
/// the first turn. The listener is no longer among them: `serve` hands one
/// in already bound (plan A1).
pub(crate) async fn build_engine(
    bot: &BotConfig,
    mode: Mode,
    max_requests: Option<u32>,
) -> Result<BuiltBot, StartupError> {
    // The bot's resolved config — the shared `config.toml` with this bot's
    // `[[bots]]` fields already laid over it (S3). Everything below reads it
    // exactly as it read the process-wide config before.
    let cfg = &bot.app;
    // Both were resolved in `main` before the subcommands, which is where
    // they are still reported from; re-resolving here is pure, and keeps
    // the factory a function of the bot's config alone.
    let schema_profile = cfg.llm.schema_profile().map_err(StartupError::Llm)?;

    let (tcp, cli_session, shared_store) = match mode {
        Mode::Cli { session } => (None, session, None),
        Mode::Serve {
            channel,
            addr,
            store,
        } => (Some((channel, addr)), String::new(), Some(store)),
    };
    let serve = tcp.is_some();
    // Plan B7: which bot's file this engine's clients trace into. The
    // terminal is `None` — one bot on one box, where NS_TRACE names the
    // file itself and always has.
    let trace_bot: Option<&str> = serve.then_some(bot.id.as_str());

    // One model writes the reply and chooses the actions, so there is one
    // target to resolve. The summarizer still resolves on its own, and can
    // still sit on a different model from the turn loop.
    let emitter_target = role(cfg, Role::Emitter)?;
    let emitter_key = key(&emitter_target)?;

    // Settled before anything is built or dialled. `build_tools` opens the
    // pointer socket and arms an agent; failing after that on a typo in
    // `[memory]` means the config was rejected only once it had already
    // reached out to another machine. Every semantic check the chat path
    // needs happens here, in one place, while the process still holds
    // nothing.
    let remember_residual = cfg
        .memory
        .remember_residual()
        .map_err(StartupError::Config)?;
    let budget_mode = cfg.memory.budget_mode().map_err(StartupError::Config)?;
    // Which knob this is depends on the mode: the terminal is one person
    // typing and stays serial, serving overlaps the waiting of several
    // conversations (plan B6).
    let worker_slots = cfg.engine.slots_for(serve).map_err(StartupError::Config)?;

    let transport = Arc::new(nsllm::transport::ReqwestTransport::new());
    let rules = load_rules(cfg)?;
    let tools = build_tools(cfg, schema_profile).await?;
    if let Some(note) = cfg.datastore_router_note() {
        eprintln!("{note}");
    }

    // M7 T0.1: the engine hands each of its own calls a sink of its own
    // through the call's context, so this one is only the fallback for calls
    // made outside a turn — and it is what names the role in every record.
    let usage = Arc::new(nscore::UsageSink::new());

    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(
        nsllm::emitter::CloudEmitter::new(
            crate::client_for(&emitter_target, transport.clone(), &emitter_key, trace_bot)
                .with_usage_sink(usage.clone(), "emitter"),
            emitter_target.model.clone(),
        )
        .with_shape(shape(
            cfg,
            &emitter_target,
            nsllm::emitter::default_shape(),
        )?)
        // M10 P4. Both halves have to hold: the endpoint must forward a
        // breakpoint at all, and the operator must have said the emitter
        // prefix is worth one. Either off means the request is today's.
        .with_prompt_cache(emitter_target.prompt_cache && cfg.llm.prompt_cache_emitter),
    ));
    // `serve` hands every bot the one store it opened; the terminal opens its own.
    let memory: Arc<dyn nscore::MemoryStore> = match shared_store {
        Some(store) => store,
        None => Arc::new(crate::models::store(cfg)?),
    };
    b.set_memory(memory);
    // Says whether the local model service is answering, when one is asked
    // for. Before the channel so the line lands with the other startup
    // reports rather than in the middle of the first turn.
    crate::models::announce(&cfg.models).await;
    let serve_addr = tcp.as_ref().map(|(_, addr)| *addr);
    // Kept, not just handed over: the dispatcher the caller builds reads the
    // same channel the engine was built on, and the engine will not give it
    // back (plan B2).
    let channel: Arc<dyn Channel> = match tcp {
        // `serve`: the caller's channel and nothing else — no stdin, and no
        // compose box, which joins a desktop to *one* session.
        Some((channel, _)) => channel,
        None => {
            // stdin, plus the desktop's compose box when there is one to
            // read. The agent has offered that channel since 2026-09-05 and
            // nothing collected it; a line typed into the badge went into
            // the outbox and stopped there.
            let cli = nschannel_cli::CliChannel::new_stdio().with_session(cli_session.clone());
            match desktop_messages(cfg).await {
                Some(client) => Arc::new(nscomponents_std::desktop_channel::WithDesktop::spawn(
                    cli,
                    client,
                    SessionId(cli_session),
                )),
                None => Arc::new(cli),
            }
        }
    };
    b.set_shared_channel(channel.clone());
    // M6 §5.1: the rolling summary runs on its own role (model, provider,
    // key), so it can be swapped without touching the emitter or replier.
    if cfg.memory.summary_every_turns > 0 {
        let target = role(cfg, Role::Summarizer)?;
        match target.key() {
            Some(role_key) => {
                let c = crate::client_for(&target, transport.clone(), &role_key, trace_bot)
                    .with_usage_sink(usage.clone(), "summarizer");
                b.set_summarizer(Box::new(
                    nsllm::summarizer::CloudSummarizer::new(c, target.model.clone())
                        .with_shape(shape(cfg, &target, nsllm::summarizer::default_shape())?)
                        // M11 T0.5: the fixed fields as a schema, where the
                        // endpoint the summarizer actually reaches knows the
                        // field. The prompt keeps asking for JSON either way.
                        .with_structured_output(
                            nsllm::provider::for_base_url(target.base_url_or_default())
                                .is_some_and(|p| p.structured_output),
                        )
                        .with_guidelines(cfg.memory.summary_guidelines.clone()),
                ));
            }
            None => eprintln!(
                "{} is not set — rolling summary disabled.",
                target.api_key_env
            ),
        }
    }
    if idle_pass_allowed(max_requests, cfg.evolution.enabled) {
        // Driver B: the idle timer runs this pass during quiet periods.
        // Driver B is not a dry run, so it spends by the same rule it
        // always did: `spend` only ever gates a dry run.
        b.set_consolidator(Box::new(build_pass(
            cfg,
            rules.clone(),
            &tools,
            &emitter_target,
            false,
            true,
            trace_bot,
        )));
    } else {
        if let (Some(cap), true) = (max_requests, cfg.evolution.enabled) {
            println!("metered run: the idle evolution pass is off (cap {cap})");
        }
        b.set_consolidator(Box::new(NoopConsolidator));
    }
    for t in &tools {
        b.add_tool(t.clone());
    }

    // Assembly is a gate, not a formality: it refuses a missing slot, a
    // duplicated one, two tools claiming the same name, and an action whose
    // arguments would outrank the rationale in the compiled schema. An
    // `expect` here reported all four as a panic with a backtrace, which is
    // the least useful form for the only errors a user can actually fix.
    let parts = b
        .build()
        .map_err(|e| StartupError::Harness(e.to_string()))?;
    let scope_for = scope_mapping(serve);
    let engine_cfg = EngineConfig {
        max_iterations: cfg.engine.max_iterations,
        max_emit_retries: cfg.engine.max_emit_retries,
        confirm_irreversible: cfg.engine.confirm_irreversible,
        persona: cfg.persona.text.clone(),
        templates: cfg.templates.clone(),
        learned: rules,
        idle_after: cfg.evolution.idle_after(),
        window_turns: cfg.memory.window_turns,
        caps: cfg.memory.caps(),
        facts_in_context: cfg.memory.facts_in_context,
        reply_grounding_check: cfg.memory.reply_grounding_check,
        // M13 T3.1: and the third branch, act *and* answer, likewise.
        act_and_answer: cfg.llm.act_and_answer,
        max_echo_ratio: cfg.memory.max_echo_ratio,
        scope_for,
        remember_residual,
        pinned_prefixes: cfg.memory.pinned_prefixes.clone(),
        pinned_max: cfg.memory.pinned_max,
        relevant_max: cfg.memory.relevant_max,
        obligations_max: cfg.memory.obligations_max,
        obligation_check: cfg.memory.obligation_check,
        guidance_max: cfg.memory.guidance_max,
        // M12 T3.2: the engine has no model id of its own, so the resolved
        // emitter target is what names the model notes are kept for.
        archive_foreign_notes: cfg.memory.archive_foreign_notes,
        learning_model: Some(emitter_target.model.clone()),
        // M9 T0.4 is an evaluation knob with no config key: the live harness
        // never ablates a block.
        ablate: None,
        summary_every_turns: cfg.memory.summary_every_turns,
        summary_rebuild_every: cfg.memory.summary_rebuild_every,
        summary_max_chars: cfg.memory.summary_max_chars,
        summary_input_max_chars: cfg.memory.summary_input_max_chars,
        recall_top_k: cfg.memory.recall_top_k,
        trace_verbatim_lines: cfg.memory.trace_verbatim_lines,
        tool_result_max_chars: cfg.memory.tool_result_max_chars,
        recall_sessions: cfg.memory.recall_sessions,
        schema_profile,

        prune_inapplicable: true,
        router: cfg
            .router
            .enabled
            .then(|| Arc::new(cfg.router.router()) as Arc<dyn nsengine::router::Router>),
        prompt_budget_tokens: cfg.memory.prompt_budget_tokens,
        budget_mode,
        show_budget_line: cfg.memory.show_budget_line,
        worker_slots,
        // M8 T3.2/T3.3 and M10 T3.6. Both off by default, and both inert
        // without `[models] enabled` — the store gets no encoder, so the
        // hybrid path *is* the lexical path and there are no digest vectors
        // to be near.
        recall_hybrid: cfg.recall.hybrid,
        exemplars_max: cfg.memory.exemplars_max,
        // M12 T6.1: no ceiling unless this run asked for one.
        max_requests,
        flow: cfg.resolved_flow.clone().map(Arc::new),
        // A bot runs at most one flow, and no classifier, in production: switching runs only in
        // the flow editor's test chat until hosted Jev is cleared for customer text (flow-switching
        // plan, D4 and D5). Turning `flows` on also turns on hand-offs, and a hand-off's `forget`
        // clears facts by customer scope, so for every bot of the deployment (S5r).
        flows: None,
        flow_classifier: None,
        flow_min_confidence: nsengine::turn::EngineConfig::default().flow_min_confidence,
        // Chat-elements plan: the bot's `[chat]` switch and labels. Off by default (C-D10); a
        // channel that draws only text gets the numbered fallback, which a typed number answers.
        chat_elements: cfg.chat.elements,
        labels: cfg.chat.labels.clone(),
    };
    let engine = Arc::new(Engine::new(parts, engine_cfg));
    // Under serve, one line per bot, naming it: bots may run different models (S5b). The line
    // saying where they are served is serve's, once, after every engine is built.
    match serve_addr {
        Some(_) => println!("ns-harness — {}: {}", bot.id, emitter_target.describe()),
        None => println!("ns-harness — {}", emitter_target.describe()),
    }
    if !cfg.engine.confirm_irreversible {
        // Said out loud because it is the one thing a glance at the process
        // cannot tell you, and because the gate it names is the one that would
        // otherwise have asked before anything irreversible happened.
        eprintln!(
            "ns-harness: AUTONOMOUS — irreversible actions run without asking. \
             Clicks and typing on the desktop happen unattended; the brakes left \
             are on the machine itself (touch its mouse or keyboard to suspend \
             input for 5s, or use the badge's pie menu)."
        );
    }
    if serve_addr.is_none() {
        println!("type text, /quit to exit  ·  `ns-app providers` lists the backends");
    }
    Ok(BuiltBot {
        engine,
        channel,
        worker_slots,
    })
}

pub(crate) async fn build_tools(
    cfg: &AppConfig,
    profile: nscore::SchemaProfile,
) -> Result<Vec<Arc<dyn Tool>>, StartupError> {
    let mut tools: Vec<Arc<dyn Tool>> =
        vec![Arc::new(nscomponents_std::time_tool::GetTimeTool::new())];
    let tool_transport = Arc::new(nscomponents_std::transport::ReqwestToolTransport::new());
    for hc in &cfg.http_components {
        tools.push(Arc::new(nscomponents_std::http_tool::HttpTool::new(
            hc.clone(),
            tool_transport.clone(),
        )));
    }
    if let Some(target) = cfg.pointer_target(env_override("NS_POINTER_ADDR")) {
        // A configured desktop with no token is a config error, like a role
        // with no key: refuse rather than run without the thing that was
        // asked for. An unreachable one is a warning: the machine being off
        // must not take the chat down with it, but it must be said.
        let Some(token) = target.token() else {
            return Err(StartupError::MissingPointerToken {
                env: target.token_env.clone(),
                addr: target.addr.clone(),
            });
        };
        match connect_pointer(&target.addr, &token, profile).await {
            Ok(more) => tools.extend(more),
            Err(e) => eprintln!("pointer: {e}\npointer: the desktop actions are not registered."),
        }
    }
    if let Some(ds) = &cfg.datastore {
        // `main` has already read this `.env` into the environment; reading it
        // again here keeps the datastore's own order (environment, then file).
        let secrets = datastore_secrets()?;
        let transport =
            Arc::new(nsdatastore::ReqwestTransport::new(&ds.url).map_err(datastore_error)?);
        tools.extend(datastore_tools(ds, &secrets, transport).await?);
    }
    Ok(tools)
}

fn datastore_error(e: nsdatastore::DatastoreError) -> StartupError {
    StartupError::Config(format!("[datastore] {e}"))
}

/// The datastore's keys: the environment, then the `.env` in the folder
/// `ns-app` runs from (beside `config.toml`).
pub(crate) fn datastore_secrets() -> Result<nsdatastore::Secrets, StartupError> {
    nsdatastore::Secrets::from_process(&std::path::Path::new(".").join(nsdatastore::ENV_FILE))
        .map_err(datastore_error)
}

/// DS-7 review, finding 2: the catalogue's keys (the search key and the key
/// the live check reads the shop with), read while the ports are still free,
/// so a missing key is refused naming the variable, as `shard_platforms` does
/// for WhatsApp. One `[datastore]` serves every bot, so it is checked once.
/// Sends nothing.
pub(crate) fn check_datastore_keys(
    cfg: &AppConfig,
    secrets: &nsdatastore::Secrets,
) -> Result<(), StartupError> {
    let Some(ds) = &cfg.datastore else {
        return Ok(());
    };
    secrets.key(&ds.key_env).map_err(datastore_error)?;
    ds.live_check(secrets).map_err(datastore_error)?;
    Ok(())
}

/// DS-7: the three catalogue tools of one bot's `[datastore]`, over
/// `transport`. A key set nowhere is a startup error naming its variable, as
/// for a model role. The probe is one search for no hits on the bot's
/// products index with the search key (3 s at most), so it also catches a key
/// the service refuses and a prefix with no index behind it. One that fails is
/// a warning and the tools stay registered, as for the desktop: it may be
/// fixed by the first question, and until then each tool answers that it is
/// unavailable.
pub(crate) async fn datastore_tools(
    ds: &nsdatastore::DatastoreConfig,
    secrets: &nsdatastore::Secrets,
    transport: Arc<dyn nsdatastore::SearchTransport>,
) -> Result<Vec<Arc<dyn Tool>>, StartupError> {
    let catalogue =
        nsdatastore::Catalogue::from_config(ds, secrets, transport).map_err(datastore_error)?;
    if let Err(e) = catalogue.probe().await {
        eprintln!(
            "datastore: {} does not answer a search of the products index of prefix {:?} \
             ({e});\ndatastore: search_products, get_product and search_info stay registered \
             and answer that the catalogue is unavailable until it does.",
            ds.url,
            ds.index_prefix.as_str()
        );
    }
    Ok(catalogue.into_tools())
}

/// Dial the agent's messages service, so the person at that machine can talk
/// back mid-task.
///
/// `None` on every failure, and each one says why: the compose box is an
/// addition to the conversation and must never be the reason there is no
/// conversation. An agent built before the service existed simply refuses the
/// connection, and that is worth one line, not an exit.
async fn desktop_messages(cfg: &AppConfig) -> Option<nspointer::messages::Messages> {
    let target = cfg.pointer_target(env_override("NS_POINTER_ADDR"))?;
    let addr = target.messages_target()?;
    let token = target.token()?;
    match nspointer::messages::Messages::connect(&addr, &token).await {
        Ok(m) => {
            println!(
                "desktop: reading the compose box on {addr} — press ctrl+shift+T on that \
                 machine to type a line into this conversation."
            );
            Some(m)
        }
        Err(e) => {
            eprintln!("desktop: no messages service on {addr} ({e});");
            eprintln!("desktop: the compose box will not reach this session.");
            None
        }
    }
}

/// Dial the ns-pointer agent and turn the connection into harness actions.
///
/// The same hop `ns-pointer-mcp` makes, minus the MCP layer: the engine's
/// own gates do what that layer's `confirm` argument approximates. What the
/// agent said in `ready` is printed here, since the engine has no
/// `initialize` to carry it, and a session that starts not armed or with no
/// local brake is something the person at this end should know before the
/// emitter's first click.
async fn connect_pointer(
    addr: &str,
    token: &str,
    profile: nscore::SchemaProfile,
) -> Result<Vec<Arc<dyn Tool>>, String> {
    use nspointer::client::RemotePointer;
    let dial = tokio::net::TcpStream::connect(addr);
    let stream = tokio::time::timeout(std::time::Duration::from_secs(5), dial)
        .await
        .map_err(|_| format!("no answer from the agent at {addr} within 5s"))?
        .map_err(|e| format!("cannot reach the agent at {addr}: {e}"))?;
    let _ = stream.set_nodelay(true);
    let (r, w) = stream.into_split();
    let pointer = RemotePointer::connect(tokio::io::BufReader::new(r), w, token)
        .await
        .map_err(|e| format!("agent at {addr} refused the connection: {e}"))?;
    if !pointer.local_override() {
        eprintln!(
            "pointer: warning — the agent at {addr} has no local override; nobody at that \
             machine can interrupt input sent from here by touching the mouse."
        );
    }
    if pointer.armed() == Some(false) {
        eprintln!(
            "pointer: note — the agent at {addr} is not armed; the first click, key or text \
             will be refused with needs_confirmation until someone presses the arming chord \
             on the machine."
        );
    }
    let shared: Arc<dyn nspointer::Pointer> = Arc::new(pointer);
    let tools = nscomponents_std::pointer_tool::tools(shared, profile)
        .await
        .map_err(|e| format!("could not read the screen layout from {addr}: {e}"))?;
    eprintln!("pointer: {} desktop actions on {addr}", tools.len());
    Ok(tools)
}

/// The endpoint and key the paid judge uses: config.toml's emitter account, whatever model this
/// bot names for itself (S5b). A bot without its own `model` is that account already, so its
/// emitter and key come back as they are. `None`, said on stderr, when the shared account does
/// not resolve or has no key: the judge is skipped, the rest of the pass is not.
fn judge_account(cfg: &AppConfig, emitter: &RoleTarget, key: &str) -> Option<(RoleTarget, String)> {
    let Some(shared) = &cfg.shared_llm else {
        return Some((emitter.clone(), key.to_string()));
    };
    match shared.role(Role::Emitter) {
        Ok(target) => match target.key() {
            Some(key) => Some((target, key)),
            None => {
                eprintln!("{} is not set — judge skipped.", target.api_key_env);
                None
            }
        },
        Err(e) => {
            eprintln!("judge skipped: {e}");
            None
        }
    }
}

/// Resolve a role, or refuse: an unknown provider or a missing model must
/// not fall back silently to someone else's endpoint.
pub(crate) fn role(cfg: &AppConfig, role: Role) -> Result<RoleTarget, StartupError> {
    cfg.llm.role(role).map_err(StartupError::Config)
}

/// Resolve one role's request shape, or refuse: an unparseable `reasoning`
/// or `sampling` must not be dropped silently — a shape that did not take
/// looks exactly like a model that ignores the knob (M11 T0.2/T0.3).
///
/// The coercion line prints here, once per role at startup, so a request
/// that quietly lost its `temperature` is never a mystery in a later 400.
fn shape(
    cfg: &AppConfig,
    target: &RoleTarget,
    base: nsllm::provider::RequestShape,
) -> Result<nsllm::provider::RequestShape, StartupError> {
    match cfg.llm.shape(target.role, &target.model, base) {
        Ok((shape, note)) => {
            if let Some(line) = note {
                println!("{line}");
            }
            Ok(shape)
        }
        Err(e) => Err(StartupError::Config(e)),
    }
}

fn key(target: &RoleTarget) -> Result<String, StartupError> {
    match target.key() {
        Some(k) => Ok(k),
        None => Err(StartupError::MissingApiKey {
            env: target.api_key_env.clone(),
            role: target.role.as_str().to_string(),
        }),
    }
}

/// Load learned.toml (fatal when unparsable: a bad rule set must not be
/// silently ignored — the pass would then propose against the wrong base).
pub(crate) fn load_rules(cfg: &AppConfig) -> Result<RulesHandle, StartupError> {
    match nsevolution::files::load_rules(std::path::Path::new(&cfg.evolution.learned_path)) {
        Ok(r) => Ok(Arc::new(nsengine::arc_swap::ArcSwap::from_pointee(r))),
        Err(e) => Err(StartupError::Rules {
            path: cfg.evolution.learned_path.clone(),
            detail: e.to_string(),
        }),
    }
}

/// Whether driver B — the idle evolution pass — may be installed.
///
/// It may not on a metered run. `--max-requests` is enforced inside the turn
/// loop (`EngineConfig::max_requests`), and the idle pass runs *between*
/// turns, on its own timer, spending real requests that the cap never sees.
/// A run told to spend at most N would quietly spend more than N, and the
/// whole point of the flag is that the number it prints is the number.
fn idle_pass_allowed(max_requests: Option<u32>, enabled: bool) -> bool {
    enabled && max_requests.is_none()
}

pub(crate) fn build_pass(
    cfg: &AppConfig,
    rules: RulesHandle,
    tools: &[Arc<dyn Tool>],
    emitter: &RoleTarget,
    dry_run: bool,
    spend: bool,
    // Plan B7: the bot whose trace file the pass's own paid lanes append
    // to. `None` is the terminal and `ns-app evolve`, which are one bot.
    trace_bot: Option<&str>,
) -> nsevolution::pass::EvolutionPass {
    let specs: Vec<nscore::ActionSpec> = tools.iter().map(|t| t.spec().clone()).collect();
    let mut pass_cfg = cfg.evolution.pass_config(dry_run, &cfg.memory, &cfg.models);
    // M12 T0.2: the flag the pass consults before it enters a paid lane.
    pass_cfg.spend = spend;
    // Chat-elements plan: a recording with elements replays under the flow and labels it ran with.
    pass_cfg.flow = cfg.resolved_flow.clone().map(Arc::new);
    pass_cfg.labels = cfg.chat.labels.clone();
    let evaluate_cfg = pass_cfg.evaluate.clone();
    let mut pass = nsevolution::pass::EvolutionPass::new(
        rules,
        specs.clone(),
        std::path::PathBuf::from(&cfg.evolution.learned_path),
        std::path::PathBuf::from(&cfg.evolution.ledger_path),
        pass_cfg,
    );
    // M10 T5.3: the local scorer joins the always-present symbolic one when
    // `[models] enabled`, and only then. It needs no key — that is the whole
    // point of it — so it is added before the notes lane's key check, and a
    // pass with no API key still grades with it.
    //
    // Nothing here checks whether the service is up. It should not: the lane
    // disables itself after two unreachable calls and reports every signal
    // `Unavailable`, so a service that is down costs two timeouts and prints
    // `unavailable (service down)` beside its κ. A reachability probe at
    // startup would only be a third way to learn the same thing, one pass
    // earlier.
    if cfg.models.enabled {
        pass = pass.with_evaluator(std::sync::Arc::new(
            nsevolution::local::LocalEvaluator::new(
                nsevolution::local::LocalConfig {
                    base_url: cfg.models.base_url.clone(),
                    timeout_ms: cfg.models.timeout_ms,
                    reask_cosine: cfg.models.reask_cosine,
                    relevance_cut: cfg.models.relevance_cut,
                    embed_model: cfg.recall.embed_model.clone(),
                },
                // The local scorer keeps the structural half of the symbolic
                // checks rather than re-deriving it: I6 is two logged facts
                // and grounding is span attribution, and an embedding
                // improves on neither.
                nsevolution::evaluate::SymbolicEvaluator {
                    cfg: evaluate_cfg.clone(),
                },
            ),
        ));
    }
    match emitter.key() {
        None => {
            eprintln!(
                "{} is not set — notes lane skipped (symbolic lane needs no key).",
                emitter.api_key_env
            );
            pass
        }
        Some(key) => {
            let transport = Arc::new(nsllm::transport::ReqwestTransport::new());
            let model = emitter.model.clone();
            // M12 T0.3: one sink per paid lane. The judge counts its own
            // grades, but nothing counted the notes lane, which is where a
            // pass actually spends — so each lane's client records into a
            // sink of its own and the report sums them per run.
            let judge_sink = Arc::new(nscore::UsageSink::new());
            let proposer_sink = Arc::new(nscore::UsageSink::new());
            let probe_sink = Arc::new(nscore::UsageSink::new());
            let mut lane_sinks: Vec<(String, Arc<nscore::UsageSink>)> = Vec::new();
            // M11 T1.3: the paid judge, and only when `[models] judge_model`
            // names one. `for_model` is the gate — `None` in, `None` out —
            // so an unset id cannot reach a request, and `pass` is handed
            // back unchanged. It rides config.toml's emitter endpoint, key
            // and throttle because it is the same provider account; what
            // makes it not a role is that it is added here, to the idle
            // pass, and nowhere a turn can see it. S5b: config.toml's, not a
            // bot's own `model`, so one bot on another provider does not
            // send every grade there.
            let mut pass = pass;
            let account = cfg
                .models
                .judge_model
                .as_ref()
                .and_then(|_| judge_account(cfg, emitter, &key));
            let judge = account.and_then(|(judge_target, judge_key)| {
                nsevolution::client_eval::ClientEvaluator::for_model(
                    cfg.models.judge_model.as_deref(),
                    crate::client_for(&judge_target, transport.clone(), &judge_key, trace_bot)
                        .with_usage_sink(judge_sink.clone(), "judge"),
                    |c| nsevolution::client_eval::JudgeConfig {
                        // Sonnet 5's shape, and harmless on anything else: no
                        // sampling key at all, one short reasoning block, a
                        // 1,024-token cap on a two-field answer.
                        unsampled: true,
                        structured_output: nsllm::provider::for_base_url(
                            judge_target.base_url_or_default(),
                        )
                        .is_some_and(|p| p.structured_output),
                        ..c
                    },
                    nsevolution::evaluate::SymbolicEvaluator { cfg: evaluate_cfg },
                )
            });
            if let Some(judge) = judge {
                eprintln!(
                    "judge: {} grades up to {} turns per idle pass, κ-gated at {:.2}.",
                    cfg.models.judge_model.as_deref().unwrap_or_default(),
                    cfg.models.evaluate_budget_turns,
                    cfg.models.evaluator_min_kappa
                );
                pass = pass.with_evaluator(std::sync::Arc::new(judge));
                lane_sinks.push(("judge".into(), judge_sink));
            }
            // The probe builds a fresh emitter per run, on the same target.
            // Each of those clients records into the one probe sink, so a
            // lane that builds a client per probed session is still one
            // number in the report.
            let factory_target = emitter.clone();
            let factory_transport = transport.clone();
            let factory_key = key.clone();
            let factory_model = model.clone();
            let factory_sink = probe_sink.clone();
            // The factory outlives this call, so the bot it traces under
            // is owned rather than borrowed from the config.
            let factory_trace = trace_bot.map(str::to_string);
            let emitter_factory: nsevolution::notes::EmitterFactory = Arc::new(move || {
                let c = crate::client_for(
                    &factory_target,
                    factory_transport.clone(),
                    &factory_key,
                    factory_trace.as_deref(),
                )
                .with_usage_sink(factory_sink.clone(), "probe");
                Box::new(nsllm::emitter::CloudEmitter::new(c, factory_model.clone()))
                    as Box<dyn nscore::Emitter>
            });
            let probe = nsevolution::notes::LiveProbe {
                emitter: emitter_factory,
                known_specs: specs,
                persona: cfg.persona.text.clone(),
            };
            let proposer = nsevolution::notes::ClientNoteProposer {
                client: crate::client_for(emitter, transport, &key, trace_bot)
                    .with_usage_sink(proposer_sink.clone(), "notes-proposer"),
                model,
            };
            lane_sinks.push(("proposer".into(), proposer_sink));
            lane_sinks.push(("probes".into(), probe_sink));
            pass.with_notes(Box::new(probe), Box::new(proposer))
                .with_lane_sinks(lane_sinks)
        }
    }
}

/// M6 §6.6: the fact scope of each session. The CLI is single-user, so every
/// session shares `global`. `serve` is a multi-user channel, and a global
/// scope there is a leak (what one client tells the engine would surface as a
/// standing fact in every other client's context), so each customer is its
/// own scope: `fact_scope`, the session id without its bot (S4d), so every
/// bot reads what another learned about the same customer on the same channel.
fn scope_mapping(serve: bool) -> Arc<dyn Fn(&SessionId) -> String + Send + Sync> {
    if serve {
        Arc::new(|sid| fact_scope(sid).to_string())
    } else {
        Arc::new(|_| "global".to_string())
    }
}

/// The fact scope of a serve session: its id after the first `/`, which is the
/// bot (`sales/web/u1` → `web/u1`), so the bots of one deployment share what they
/// learn about one customer. The channel stays in the scope, so a WhatsApp customer
/// and a web user never share facts. An id with no `/` is its own scope.
pub(crate) fn fact_scope(sid: &SessionId) -> &str {
    sid.0
        .split_once('/')
        .map_or(sid.0.as_str(), |(_bot, rest)| rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fixture bot set whose base config reaches nothing: the local
    /// provider resolves a key without one being exported, and every path it
    /// writes to lives under `root`. `listen` is the address the caller has
    /// already bound, which is the whole point of the serve tests below.
    fn serve_fixture(root: &std::path::Path, listen: SocketAddr, ids: &[&str]) -> Vec<BotConfig> {
        // One shared store, and learned and ledger paths each bot derives its own from, all
        // under `root`.
        let mut base = format!(
            "[llm]\nprovider = \"ollama\"\n\
             [serve]\nlisten = {:?}\n\
             [store]\npath = {:?}\n\
             [evolution]\nlearned_path = {:?}\nledger_path = {:?}\n",
            listen.to_string(),
            root.join("ns.sqlite").display().to_string(),
            root.join("learned.toml").display().to_string(),
            root.join("ledger.json").display().to_string()
        );
        for id in ids {
            base.push_str(&format!("[[bots]]\nid = {id:?}\n"));
        }
        crate::bots::load_bots(&base, root).expect("the fixture bots")
    }

    /// A bot set where each named bot has a WhatsApp account on the
    /// number given, with its secrets in env vars named after it.
    /// Every environment variable is named for `scope` as well as for the
    /// bot, because the environment is the process's and these tests run
    /// beside each other: one that unsets a variable to prove a refusal would
    /// otherwise unset it under another test that is mid-assertion.
    fn whatsapp_fixture(
        root: &std::path::Path,
        scope: &str,
        accounts: &[(&str, &str)],
    ) -> Vec<crate::bots::BotConfig> {
        let addr: SocketAddr = "127.0.0.1:7399".parse().expect("a literal address");
        let ids: Vec<&str> = accounts.iter().map(|(id, _)| *id).collect();
        let mut set = serve_fixture(root, addr, &ids);
        // S3: one shared `[whatsapp]` holds the secrets, named for the scope and every bot;
        // each bot lists its own number. Set on the bots directly, so a set `load_bots` would
        // refuse (one number twice) still reaches `shard_platforms`.
        let up = format!("{}_{}", scope, ids.join("_")).to_uppercase();
        std::env::set_var(format!("NS_TEST_WA_TOKEN_{up}"), "a-graph-token");
        std::env::set_var(format!("NS_TEST_WA_SECRET_{up}"), "an-app-secret");
        for (bot, (id, number)) in set.iter_mut().zip(accounts) {
            assert_eq!(&bot.id, id, "the fixture keeps the order it was given");
            bot.app.whatsapp = Some(crate::config::WhatsAppSection {
                phone_number_id: String::new(),
                access_token_env: format!("NS_TEST_WA_TOKEN_{up}"),
                app_secret_env: format!("NS_TEST_WA_SECRET_{up}"),
                graph_version: "v21.0".into(),
            });
            bot.whatsapp_numbers = vec![(*number).to_string()];
        }
        set
    }

    /// The process environment, as the lookup these tests read keys through.
    fn env(name: &str) -> Option<String> {
        std::env::var(name).ok()
    }

    /// The store's inbox, as serve hands it to the endpoint.
    fn inbox(root: &std::path::Path) -> Arc<dyn nscore::Inbox> {
        Arc::new(nsmemory_sqlite::SqliteStore::open(&root.join("ns.sqlite")).expect("a store"))
    }

    fn http_with_verify(env: &str) -> crate::config::HttpSection {
        std::env::set_var(env, "verify-me");
        crate::config::HttpSection {
            listen: "127.0.0.1:0".into(),
            whatsapp_verify_token_env: env.into(),
            // In memory: a test must not write a dedupe file beside the
            // repository, and what the file does is `SeenIds`' own test.
            seen_path: String::new(),
            ..crate::config::HttpSection::default()
        }
    }

    /// A bot with no `[whatsapp]` is simply not reachable that way, and
    /// a shard of such bots opens no webhook endpoint at all.
    #[test]
    fn a_set_with_no_platform_account_serves_no_webhooks() {
        let root = tempfile::tempdir().expect("tempdir");
        let addr: SocketAddr = "127.0.0.1:7399".parse().expect("a literal address");
        let set = serve_fixture(root.path(), addr, &["acme"]);
        let platforms = shard_platforms(
            &set,
            &http_with_verify("NS_TEST_WA_VERIFY_NONE"),
            inbox(root.path()),
            &env,
        )
        .expect("nothing to configure");
        assert!(platforms.endpoints.is_empty());
        assert!(platforms.whatsapp_closed.is_none(), "nothing to close");
    }

    #[test]
    fn two_bots_claiming_one_whatsapp_number_are_refused_naming_both() {
        let root = tempfile::tempdir().expect("tempdir");
        // A copy-pasted `[[bots]]` entry, which is the likeliest way one
        // bot's customers ever reach another's engine.
        let set = whatsapp_fixture(root.path(), "dup", &[("acme", "111"), ("globex", "111")]);
        let err = match shard_platforms(
            &set,
            &http_with_verify("NS_TEST_WA_VERIFY_DUP"),
            inbox(root.path()),
            &env,
        ) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("two bots on one business number must be refused"),
        };
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("globex"), "{err}");
        assert!(err.contains("111"), "{err}");

        // Their own numbers, and the same set is fine.
        let set = whatsapp_fixture(root.path(), "dup", &[("acme", "111"), ("globex", "222")]);
        assert_eq!(
            shard_platforms(
                &set,
                &http_with_verify("NS_TEST_WA_VERIFY_DUP"),
                inbox(root.path()),
                &env
            )
            .expect("two accounts, one endpoint")
            .endpoints
            .len(),
            1,
            "one endpoint serves every bot on the platform"
        );
    }

    /// WhatsApp plan W2: the names serve's start line checks for an exported value.
    #[test]
    fn the_three_whatsapp_key_names_are_the_ones_the_config_gives() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = whatsapp_fixture(root.path(), "names", &[("acme", "111")]);
        assert_eq!(
            whatsapp_key_names(&set, &http_with_verify("NS_TEST_WA_VERIFY_NAMES")),
            [
                "NS_TEST_WA_TOKEN_NAMES_ACME",
                "NS_TEST_WA_SECRET_NAMES_ACME",
                "NS_TEST_WA_VERIFY_NAMES"
            ]
        );
        let addr: SocketAddr = "127.0.0.1:7399".parse().expect("a literal address");
        let none = serve_fixture(root.path(), addr, &["acme"]);
        assert!(
            whatsapp_key_names(&none, &http_with_verify("NS_TEST_WA_VERIFY_NAMES")).is_empty(),
            "no number, no WhatsApp keys"
        );
    }

    /// S5 review (owner, 7 Dec: "it should serve even with it"): an account whose secret is
    /// unset is not ready, not wrong. Serve starts with the webhook closed, naming the variable.
    #[test]
    fn a_whatsapp_account_whose_secret_is_unset_serves_with_the_webhook_closed() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = whatsapp_fixture(root.path(), "secret", &[("acme", "111")]);
        std::env::remove_var("NS_TEST_WA_SECRET_SECRET_ACME");
        let platforms = shard_platforms(
            &set,
            &http_with_verify("NS_TEST_WA_VERIFY_SECRET"),
            inbox(root.path()),
            &env,
        )
        .expect("an unfinished account does not stop serve");
        assert!(platforms.endpoints.is_empty(), "no endpoint opens");
        let why = platforms
            .whatsapp_closed
            .expect("the closed webhook is named");
        assert!(why.contains("acme"), "{why}");
        assert!(why.contains("NS_TEST_WA_SECRET_SECRET_ACME"), "{why}");
    }

    /// Meta will not deliver to an endpoint that cannot answer its verification handshake, so
    /// without a verification token the webhook stays closed and says so; serve starts (S5
    /// review). Without `[http] listen` the same.
    #[test]
    fn a_platform_with_no_verification_token_serves_with_the_webhook_closed() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = whatsapp_fixture(root.path(), "verify", &[("acme", "111")]);
        let mut http = http_with_verify("NS_TEST_WA_VERIFY_MISSING");
        http.whatsapp_verify_token_env = String::new();
        let closed = |http: &crate::config::HttpSection| {
            let platforms =
                shard_platforms(&set, http, inbox(root.path()), &env).expect("serve starts");
            assert!(platforms.endpoints.is_empty(), "no endpoint opens");
            platforms.whatsapp_closed.expect("the reason is given")
        };
        let why = closed(&http);
        assert!(why.contains("whatsapp_verify_token_env"), "{why}");

        // Named but unset is the same, with the variable in it.
        http.whatsapp_verify_token_env = "NS_TEST_WA_VERIFY_UNSET".into();
        std::env::remove_var("NS_TEST_WA_VERIFY_UNSET");
        let why = closed(&http);
        assert!(why.contains("NS_TEST_WA_VERIFY_UNSET"), "{why}");

        // Nowhere to deliver to.
        let mut http = http_with_verify("NS_TEST_WA_VERIFY_NOLISTEN");
        http.listen = String::new();
        let why = closed(&http);
        assert!(why.contains("[http] listen"), "{why}");
    }

    /// A `config.toml` with `[http]`, one `[whatsapp]` account and each bot's numbers, as a reload
    /// reads it (WhatsApp plan W3). `bots` is `(id, numbers)`.
    fn reload_config(bots: &[(&str, &[&str])]) -> String {
        let mut text = "[llm]\nprovider = \"ollama\"\n\
             [http]\nlisten = \"127.0.0.1:0\"\nwhatsapp_verify_token_env = \"W3_VERIFY\"\n\
             [whatsapp]\naccess_token_env = \"W3_TOKEN\"\napp_secret_env = \"W3_SECRET\"\n"
            .to_string();
        for (id, numbers) in bots {
            text.push_str(&format!(
                "[[bots]]\nid = {id:?}\nwhatsapp_numbers = {numbers:?}\n"
            ));
        }
        text
    }

    /// The three keys, as a lookup over a map: no process environment is touched.
    fn keys(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: std::collections::HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |name: &str| map.get(name).cloned()
    }

    fn all_keys(token: &str) -> impl Fn(&str) -> Option<String> {
        keys(&[
            ("W3_TOKEN", token),
            ("W3_SECRET", "an-app-secret"),
            ("W3_VERIFY", "verify-me"),
        ])
    }

    fn running(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_string()).collect()
    }

    fn number(id: &str, bot: &str) -> nschannel_http::whatsapp::Number {
        nschannel_http::whatsapp::Number {
            phone_number_id: id.into(),
            bot: bot.into(),
        }
    }

    /// What a reload of `text` wants, when it is to open.
    fn opened(text: &str, run: &[&str], lookup: &dyn Fn(&str) -> Option<String>) -> WhatsAppOpen {
        let root = tempfile::tempdir().expect("tempdir");
        match whatsapp_on_reload(text, root.path(), &running(run), lookup) {
            Reload::Apply(Wanted::Open(open)) => open,
            Reload::Apply(Wanted::Closed { why }) => panic!("closed: {why}"),
            Reload::Keep { why } => panic!("kept: {why}"),
        }
    }

    /// What a reload of `text` wants, when it is to close.
    fn closed_by(text: &str, run: &[&str], lookup: &dyn Fn(&str) -> Option<String>) -> WhyClosed {
        let root = tempfile::tempdir().expect("tempdir");
        match whatsapp_on_reload(text, root.path(), &running(run), lookup) {
            Reload::Apply(Wanted::Closed { why }) => why,
            Reload::Apply(Wanted::Open(_)) => panic!("opened"),
            Reload::Keep { why } => panic!("kept: {why}"),
        }
    }

    /// W3, open: a finished account opens with every number routed to its bot.
    #[test]
    fn a_finished_account_opens_with_every_number_routed_to_its_bot() {
        let text = reload_config(&[("sales", &["111"]), ("returns", &["222"])]);
        let open = opened(&text, &["sales", "returns"], &all_keys("a-graph-token"));
        assert_eq!(
            open.numbers,
            [number("111", "sales"), number("222", "returns")]
        );
        assert!(open.left_out.is_empty());
        assert_eq!(open.account.access_token, "a-graph-token");
        assert_eq!(open.account.app_secret, "an-app-secret");
        assert_eq!(open.verify_token, "verify-me");
        assert_eq!(open.graph_version, crate::config::default_graph_version());
    }

    /// W3, close: a secret taken away closes the webhook, naming the variable.
    #[test]
    fn a_removed_app_secret_closes_naming_the_variable() {
        let text = reload_config(&[("sales", &["111"])]);
        let lookup = keys(&[("W3_TOKEN", "a-graph-token"), ("W3_VERIFY", "verify-me")]);
        let why = closed_by(&text, &["sales"], &lookup);
        assert_eq!(
            why,
            WhyClosed::SecretUnset {
                bot: "sales".into(),
                env: "W3_SECRET".into()
            }
        );
        assert!(why.to_string().contains("W3_SECRET"), "{why}");

        // The verification token too.
        let lookup = keys(&[("W3_TOKEN", "a-graph-token"), ("W3_SECRET", "s")]);
        assert_eq!(
            closed_by(&text, &["sales"], &lookup),
            WhyClosed::VerifyUnset {
                env: "W3_VERIFY".into()
            }
        );
    }

    /// W3, re-route: a number moved between two running bots is routed to the new one.
    #[test]
    fn a_number_moved_to_another_running_bot_is_routed_there() {
        let lookup = all_keys("a-graph-token");
        let run = ["sales", "returns"];
        let before = opened(
            &reload_config(&[("sales", &["111", "222"]), ("returns", &[])]),
            &run,
            &lookup,
        );
        assert_eq!(
            before.numbers,
            [number("111", "sales"), number("222", "sales")]
        );
        let after = opened(
            &reload_config(&[("sales", &["111"]), ("returns", &["222"])]),
            &run,
            &lookup,
        );
        assert_eq!(
            after.numbers,
            [number("111", "sales"), number("222", "returns")]
        );
    }

    /// W3, refresh: a rotated access token is in what the reload wants.
    #[test]
    fn a_rotated_access_token_is_what_the_reload_opens_with() {
        let text = reload_config(&[("sales", &["111"])]);
        let first = opened(&text, &["sales"], &all_keys("token-one"));
        let second = opened(&text, &["sales"], &all_keys("token-two"));
        assert_eq!(first.account.access_token, "token-one");
        assert_eq!(second.account.access_token, "token-two");
    }

    /// W3, Q4: a number under a bot this process does not run is left out; the rest opens.
    #[test]
    fn a_number_under_a_bot_serve_does_not_run_is_left_out() {
        let text = reload_config(&[("sales", &["111"]), ("support", &["333"])]);
        let open = opened(&text, &["sales"], &all_keys("a-graph-token"));
        assert_eq!(open.numbers, [number("111", "sales")]);
        assert_eq!(open.left_out, [number("333", "support")]);
    }

    /// W3, hazard 4c.4: a config that does not load is not applied, and says why.
    #[test]
    fn a_config_that_does_not_load_is_kept() {
        let root = tempfile::tempdir().expect("tempdir");
        let lookup = all_keys("a-graph-token");
        let run = running(&["sales", "returns"]);
        // Half-written.
        let half = &reload_config(&[("sales", &["111"])])[..40];
        let Reload::Keep { why } = whatsapp_on_reload(half, root.path(), &run, &lookup) else {
            panic!("a half-written file must be kept, not applied");
        };
        assert!(why.contains("config.toml"), "{why}");
        // A number claimed twice.
        let twice = reload_config(&[("sales", &["111"]), ("returns", &["111"])]);
        let Reload::Keep { why } = whatsapp_on_reload(&twice, root.path(), &run, &lookup) else {
            panic!("a number claimed twice must be kept, not applied");
        };
        assert!(why.contains("111"), "{why}");
    }

    /// W3, N9: `[whatsapp]` with no number left closes the webhook on a reload, and a start
    /// still refuses the same file.
    #[test]
    fn whatsapp_with_no_number_closes_on_a_reload_and_is_refused_at_start() {
        let text = reload_config(&[("sales", &[]), ("returns", &[])]);
        assert_eq!(
            closed_by(&text, &["sales", "returns"], &all_keys("a-graph-token")),
            WhyClosed::NoNumber
        );
        let root = tempfile::tempdir().expect("tempdir");
        let err = match crate::bots::load_bots(&text, root.path()) {
            Err(e) => e,
            Ok(_) => panic!("a start refuses [whatsapp] with no number"),
        };
        assert!(
            matches!(err, crate::bots::BotError::WhatsAppWithoutNumber),
            "{err}"
        );
        assert!(
            err.to_string()
                .contains("[whatsapp] is set but no number is"),
            "{err}"
        );
    }

    /// A `config.toml` with `[http]` and each bot's Telegram token variable (Telegram plan T3).
    /// `bots` is `(id, variable)`.
    fn telegram_config(public_url: &str, bots: &[(&str, Option<&str>)]) -> String {
        let mut text = format!(
            "[llm]\nprovider = \"ollama\"\n\
             [http]\nlisten = \"127.0.0.1:0\"\npublic_url = {public_url:?}\n"
        );
        for (id, env) in bots {
            text.push_str(&format!("[[bots]]\nid = {id:?}\n"));
            if let Some(env) = env {
                text.push_str(&format!("telegram_token_env = {env:?}\n"));
            }
        }
        text
    }

    /// What a reload of `text` wants of Telegram.
    fn telegram_reload(
        text: &str,
        run: &[&str],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> Reload<TelegramWanted> {
        let root = tempfile::tempdir().expect("tempdir");
        telegram_on_reload(text, root.path(), &running(run), lookup)
    }

    fn telegram_opened(
        text: &str,
        run: &[&str],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> TelegramOpen {
        match telegram_reload(text, run, lookup) {
            Reload::Apply(TelegramWanted::Open(open)) => open,
            Reload::Apply(TelegramWanted::Closed { why }) => panic!("closed: {why}"),
            Reload::Keep { why } => panic!("kept: {why}"),
        }
    }

    fn telegram_closed_by(
        text: &str,
        run: &[&str],
        lookup: &dyn Fn(&str) -> Option<String>,
    ) -> TelegramClosed {
        match telegram_reload(text, run, lookup) {
            Reload::Apply(TelegramWanted::Closed { why }) => why,
            Reload::Apply(TelegramWanted::Open(_)) => panic!("opened"),
            Reload::Keep { why } => panic!("kept: {why}"),
        }
    }

    fn tg_bots(open: &TelegramOpen) -> Vec<(String, String)> {
        open.bots
            .iter()
            .map(|b| (b.bot.clone(), b.token.clone()))
            .collect()
    }

    /// T3, open: every running bot with its token set, delivered to `<public_url>/hooks/telegram`.
    #[test]
    fn telegram_opens_with_every_bot_s_token() {
        let text = telegram_config(
            "https://bot.example.com/",
            &[("sales", Some("T3_SALES")), ("returns", Some("T3_RETURNS"))],
        );
        let lookup = keys(&[("T3_SALES", "1:sales"), ("T3_RETURNS", "2:returns")]);
        let open = telegram_opened(&text, &["sales", "returns"], &lookup);
        assert_eq!(
            tg_bots(&open),
            [
                ("sales".to_string(), "1:sales".to_string()),
                ("returns".to_string(), "2:returns".to_string())
            ]
        );
        assert_eq!(open.webhook_url, "https://bot.example.com/hooks/telegram");
        assert_eq!(open.api_base, nschannel_http::telegram::DEFAULT_API_BASE);
        assert!(open.unset.is_empty() && open.left_out.is_empty());
    }

    /// T3, close: a removed token closes that bot only; with every token gone, Telegram closes,
    /// naming them. No bot naming a token is no Telegram.
    #[test]
    fn a_removed_telegram_token_closes_that_bot_only() {
        let text = telegram_config(
            "https://bot.example.com",
            &[("sales", Some("T3_SALES")), ("returns", Some("T3_RETURNS"))],
        );
        let run = ["sales", "returns"];
        let open = telegram_opened(&text, &run, &keys(&[("T3_SALES", "1:sales")]));
        assert_eq!(
            tg_bots(&open),
            [("sales".to_string(), "1:sales".to_string())]
        );
        assert_eq!(
            open.unset,
            [("returns".to_string(), "T3_RETURNS".to_string())]
        );
        let why = telegram_closed_by(&text, &run, &keys(&[]));
        assert_eq!(
            why,
            TelegramClosed::NoTokenSet {
                envs: vec!["T3_SALES".into(), "T3_RETURNS".into()]
            }
        );
        assert!(why.to_string().contains("T3_RETURNS"), "{why}");
        let none = telegram_config("https://bot.example.com", &[("sales", None)]);
        assert_eq!(
            telegram_closed_by(&none, &["sales"], &keys(&[])),
            TelegramClosed::NoBot
        );
    }

    /// T3: Telegram delivers only over HTTPS and to four ports; without an address it cannot be
    /// told where to deliver.
    #[test]
    fn a_public_url_telegram_cannot_deliver_to_closes_it() {
        let lookup = keys(&[("T3_SALES", "1:sales")]);
        let closed = |url: &str| {
            telegram_closed_by(
                &telegram_config(url, &[("sales", Some("T3_SALES"))]),
                &["sales"],
                &lookup,
            )
        };
        assert_eq!(closed(""), TelegramClosed::NoPublicUrl);
        for url in [
            "https://bot.example.com:8787",
            "http://bot.example.com",
            "bot.example.com",
            "https://",
        ] {
            assert!(
                matches!(closed(url), TelegramClosed::PublicUrl { .. }),
                "{url}"
            );
        }
        for (url, webhook) in [
            (
                "https://bot.example.com:8443/ns/",
                "https://bot.example.com:8443/ns/hooks/telegram",
            ),
            (
                "https://[2001:db8::1]:443",
                "https://[2001:db8::1]:443/hooks/telegram",
            ),
        ] {
            let open = telegram_opened(
                &telegram_config(url, &[("sales", Some("T3_SALES"))]),
                &["sales"],
                &lookup,
            );
            assert_eq!(open.webhook_url, webhook);
        }
    }

    /// T3, as WhatsApp's Q4: a token under a bot this process does not run is left out.
    #[test]
    fn a_telegram_bot_serve_does_not_run_is_left_out() {
        let text = telegram_config(
            "https://bot.example.com",
            &[("sales", Some("T3_SALES")), ("support", Some("T3_SUPPORT"))],
        );
        let lookup = keys(&[("T3_SALES", "1:sales"), ("T3_SUPPORT", "3:support")]);
        let open = telegram_opened(&text, &["sales"], &lookup);
        assert_eq!(
            tg_bots(&open),
            [("sales".to_string(), "1:sales".to_string())]
        );
        assert_eq!(open.left_out, ["support"]);
    }

    /// T3: one token in two variables would make one Telegram bot answer as two: refused at start,
    /// kept on a reload. The adapter is built from the bots and the API base.
    #[test]
    fn one_telegram_token_in_two_variables_is_refused() {
        let text = telegram_config(
            "https://bot.example.com",
            &[("sales", Some("T3_SALES")), ("returns", Some("T3_RETURNS"))],
        );
        let lookup = keys(&[("T3_SALES", "1:same"), ("T3_RETURNS", "1:same")]);
        let Reload::Keep { why } = telegram_reload(&text, &["sales", "returns"], &lookup) else {
            panic!("a token in two variables must be kept, not applied");
        };
        assert!(
            why.contains("T3_SALES") && why.contains("T3_RETURNS"),
            "{why}"
        );
        let root = tempfile::tempdir().expect("tempdir");
        let set = crate::bots::load_bots(&text, root.path()).expect("loads");
        assert!(telegram_wanted(&set, &set[0].app.http, &running(&["sales"]), &lookup).is_ok());
        let open = telegram_opened(&text, &["sales"], &lookup);
        use nschannel_http::platform::Platform as _;
        assert_eq!(open.adapter().name(), nschannel_http::telegram::CHANNEL);
    }

    /// One bot's side of a listener the caller has bound: what `serve`
    /// hands each engine, and what `Mode::Serve` takes. Opened on the
    /// listener's hub as `serve` opens each bot at startup; `local` is
    /// the bot a shared-token listener speaks for.
    async fn bot_channel_of(listener: &nschannel_tcp::TcpChannel) -> Arc<dyn Channel> {
        listener
            .hub()
            .open("local")
            .expect("an open hub opens a bot once")
    }

    /// Plan A6. `auth = "jwt"` and nothing to verify against is a process
    /// that could only ever refuse every client, so it is refused at
    /// startup instead — with the bot and the variable named, in both
    /// shapes the mistake takes: no variable named at all, and one named
    /// that is not exported.
    #[test]
    fn jwt_auth_with_no_signing_keys_is_refused_by_name() {
        let root = tempfile::tempdir().expect("tempdir");
        let addr: SocketAddr = "127.0.0.1:7375".parse().expect("a literal address");

        // Named nothing.
        let mut set = serve_fixture(root.path(), addr, &["acme"]);
        set[0].app.serve.auth = crate::config::AuthMode::Jwt;
        let err = match serve_resolver(&set) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("jwt with no signing keys must be refused"),
        };
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("signing_key_envs"), "{err}");

        // Named a variable nobody exported. A variable no other test
        // touches, so this cannot race one.
        std::env::remove_var("NS_TEST_A6_SIGNING_KEY");
        set[0].app.auth.signing_key_envs = vec!["NS_TEST_A6_SIGNING_KEY".into()];
        let err = match serve_resolver(&set) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("a key env that is not set must be refused"),
        };
        assert!(err.contains("acme"), "{err}");
        assert!(err.contains("NS_TEST_A6_SIGNING_KEY"), "{err}");

        // Exported, and the resolver builds.
        std::env::set_var("NS_TEST_A6_SIGNING_KEY", "a signing key");
        serve_resolver(&set).expect("the bot's verifier");
        std::env::remove_var("NS_TEST_A6_SIGNING_KEY");
    }

    /// Plan B9, S3. The shared token is one secret that names one bot, so
    /// two web bots under it would answer every client as whichever bot the
    /// token was said to stand for. Refused at startup, with both named. One
    /// web bot beside a WhatsApp-only bot (`web = false`) builds, since only
    /// the web bot can be named by a client; and one bot alone is unchanged.
    #[test]
    fn shared_auth_cannot_serve_more_than_one_web_bot() {
        let root = tempfile::tempdir().expect("tempdir");
        let addr: SocketAddr = "127.0.0.1:7380".parse().expect("a literal address");
        let mut set = serve_fixture(root.path(), addr, &["acme", "globex"]);
        let err = match serve_resolver(&set) {
            Err(e) => e.to_string(),
            Ok(_) => panic!("one token cannot tell two web bots apart"),
        };
        assert!(err.contains("acme") && err.contains("globex"), "{err}");

        // A variable no other test touches, so this cannot race one.
        std::env::set_var("NS_TEST_B9_SHARED_TOKEN", "t0k");
        for bot in &mut set {
            bot.app.serve.token_env = "NS_TEST_B9_SHARED_TOKEN".into();
        }
        set[1].web = false;
        serve_resolver(&set).expect("one web bot plus a WhatsApp-only bot under shared auth");

        // And one bot under the same auth still builds its resolver, which
        // is `ns-app serve` on a laptop exactly as it was.
        let alone = tempfile::tempdir().expect("tempdir");
        let mut set = serve_fixture(alone.path(), addr, &["acme"]);
        set[0].app.serve.token_env = "NS_TEST_B9_SHARED_TOKEN".into();
        serve_resolver(&set).expect("one bot under shared auth");
        std::env::remove_var("NS_TEST_B9_SHARED_TOKEN");
    }

    /// S3, S4b-1: one key set. A token whose `bot` claim names a bot with
    /// `web = false` is not in the web list and is refused, however well it
    /// is signed.
    #[tokio::test]
    async fn a_token_naming_a_web_disabled_bot_is_refused() {
        let root = tempfile::tempdir().expect("tempdir");
        let addr: SocketAddr = "127.0.0.1:7381".parse().expect("a literal address");
        let mut set = serve_fixture(root.path(), addr, &["sales", "returns"]);
        // A variable no other test touches, so this cannot race one.
        std::env::set_var("NS_TEST_S3C_SIGNING_KEY", "the one signing key");
        for bot in &mut set {
            bot.app.serve.auth = AuthMode::Jwt;
            bot.app.auth.signing_key_envs = vec!["NS_TEST_S3C_SIGNING_KEY".into()];
        }
        set[1].web = false;
        let resolver = serve_resolver(&set).expect("the verifier");
        let token = |bot: &str| {
            nsidentity::mint_hs256(
                b"the one signing key",
                bot,
                "u1",
                nsidentity::now_secs(),
                600,
            )
            .expect("a token")
        };
        let hello = |bot: &str| Hello {
            token: token(bot),
            session: None,
        };
        let sales = resolver
            .resolve(hello("sales"))
            .await
            .expect("the web bot's token is accepted");
        assert_eq!(sales.bot, "sales");
        assert!(
            matches!(
                resolver.resolve(hello("returns")).await,
                Err(nsidentity::Denied::UnknownBot { .. })
            ),
            "a token naming a web = false bot must be refused"
        );

        // No web bot at all: a verifier that refuses all, and no key is read.
        std::env::remove_var("NS_TEST_S3C_SIGNING_KEY");
        set[0].web = false;
        let resolver = serve_resolver(&set).expect("an empty verifier, with no key read");
        assert!(resolver.resolve(hello("sales")).await.is_err());
    }

    /// S4b-1: the one `[auth]` key set verifies a token for every web bot,
    /// whichever bot it names, while a closed bot's token is refused as an
    /// unknown bot and a token signed with any other key as a bad signature.
    #[tokio::test]
    async fn one_key_set_verifies_every_web_bots_token_and_refuses_a_closed_bots() {
        let root = tempfile::tempdir().expect("tempdir");
        let addr: SocketAddr = "127.0.0.1:7382".parse().expect("a literal address");
        let mut set = serve_fixture(root.path(), addr, &["sales", "returns", "billing"]);
        // A variable no other test touches, so this cannot race one.
        std::env::set_var("NS_TEST_S4B_SIGNING_KEY", "the bot key");
        for bot in &mut set {
            bot.app.serve.auth = AuthMode::Jwt;
            bot.app.auth.signing_key_envs = vec!["NS_TEST_S4B_SIGNING_KEY".into()];
        }
        set[2].web = false;
        let resolver = serve_resolver(&set).expect("the verifier");
        std::env::remove_var("NS_TEST_S4B_SIGNING_KEY");
        let hello = |key: &[u8], bot: &str| Hello {
            token: nsidentity::mint_hs256(key, bot, "u1", nsidentity::now_secs(), 600)
                .expect("a token"),
            session: None,
        };
        for bot in ["sales", "returns"] {
            let id = resolver
                .resolve(hello(b"the bot key", bot))
                .await
                .expect("a web bot's token is accepted");
            assert_eq!(id.bot, bot);
            assert_eq!(id.session.0, format!("{bot}/web/u1"));
        }
        let closed = resolver.resolve(hello(b"the bot key", "billing")).await;
        assert!(
            matches!(closed, Err(nsidentity::Denied::UnknownBot { ref bot }) if bot == "billing"),
            "{closed:?}"
        );
        let forged = resolver.resolve(hello(b"another key", "sales")).await;
        assert!(
            matches!(forged, Err(nsidentity::Denied::BadSignature { .. })),
            "{forged:?}"
        );
    }

    /// S3: each number a bot lists reaches that bot, with the shared
    /// `[whatsapp]` secrets, read through `load_bots` as startup reads them.
    #[test]
    fn each_whatsapp_number_reaches_its_bot() {
        let root = tempfile::tempdir().expect("tempdir");
        // Variables no other test touches, so this cannot race one.
        for env in ["NS_TEST_S3C_WA_TOKEN", "NS_TEST_S3C_WA_SECRET"] {
            std::env::set_var(env, "a-secret");
        }
        let config = "[whatsapp]\naccess_token_env = \"NS_TEST_S3C_WA_TOKEN\"\n\
             app_secret_env = \"NS_TEST_S3C_WA_SECRET\"\n\
             \
             [[bots]]\nid = \"sales\"\nwhatsapp_numbers = [\"1111\", \"3333\"]\n\
             [[bots]]\nid = \"returns\"\nweb = false\nwhatsapp_numbers = [\"2222\"]\n\
             [[bots]]\nid = \"site\"\n";
        let set = crate::bots::load_bots(config, root.path()).expect("loads");
        assert_eq!(set[0].whatsapp_numbers, ["1111", "3333"]);
        assert!(set[0].web && !set[1].web && set[2].web);
        let (_account, numbers) = whatsapp_account(&set, &env)
            .expect("the account")
            .expect("numbers are listed");
        let routes: Vec<(String, String)> = numbers
            .into_iter()
            .map(|n| (n.phone_number_id, n.bot))
            .collect();
        let route = |n: &str, b: &str| (n.to_string(), b.to_string());
        assert_eq!(
            routes,
            [
                route("1111", "sales"),
                route("3333", "sales"),
                route("2222", "returns")
            ]
        );
        assert_eq!(
            shard_platforms(
                &set,
                &http_with_verify("NS_TEST_S3C_WA_VERIFY"),
                inbox(root.path()),
                &env
            )
            .expect("one endpoint")
            .endpoints
            .len(),
            1
        );
    }

    /// S3: every bot's engine is built on the one store `serve` opened. The
    /// `[store] path` points into a folder that does not exist, so a build
    /// that opened its own store would fail; each engine holds the handle it
    /// was given instead.
    #[tokio::test]
    async fn serve_builds_every_bot_on_one_store() {
        let root = tempfile::tempdir().expect("tempdir");
        let addr: SocketAddr = "127.0.0.1:9".parse().expect("a fixture address");
        let opened = shared_store(&serve_fixture(root.path(), addr, &["sales"]));
        let mut set = serve_fixture(root.path(), addr, &["sales", "returns"]);
        let missing = root.path().join("no-such-folder").join("ns.sqlite");
        for bot in &mut set {
            bot.app.store.path = missing.display().to_string();
        }
        assert!(
            crate::models::store(&set[0].app).is_err(),
            "the fixture's own store path cannot be opened"
        );
        let before = Arc::strong_count(&opened);
        let hub = nschannel_hub::Hub::new();
        let _open = hub.ingress();
        let mut built = Vec::new();
        for bot in &set {
            let channel: Arc<dyn Channel> = hub.open(&bot.id).expect("each bot's queue");
            built.push(
                build_engine(
                    bot,
                    Mode::Serve {
                        channel,
                        addr,
                        store: opened.clone(),
                    },
                    None,
                )
                .await
                .unwrap_or_else(|e| panic!("{} could not be built: {e}", bot.id)),
            );
        }
        assert!(
            Arc::strong_count(&opened) >= before + set.len(),
            "every engine holds the one store"
        );
    }

    /// The store `serve` opens once for every bot: the first bot's `[store]`.
    fn shared_store(set: &[BotConfig]) -> Arc<dyn nscore::MemoryStore> {
        Arc::new(crate::models::store(&set[0].app).expect("the shared store"))
    }

    /// Plan A6. One token for everyone proves the caller read an env var and
    /// nothing else, so it may not be the only thing between the network and
    /// a conversation. The channel refuses it at bind; refusing it here
    /// leaves the port free and names the config key.
    #[tokio::test]
    async fn a_non_loopback_bind_under_shared_auth_is_refused_at_startup() {
        let mut cfg = ServeSection {
            listen: "0.0.0.0:9000".into(),
            ..ServeSection::default()
        };
        let err = match check_serve_address(&cfg).await {
            Err(e) => e.to_string(),
            Ok(()) => panic!("shared auth off loopback must be refused"),
        };
        assert!(err.contains("0.0.0.0:9000"), "{err}");
        assert!(err.contains("shared"), "{err}");

        // `allow_remote` says "I meant this address", not "one token is
        // enough", so it does not buy the refusal off.
        cfg.allow_remote = true;
        assert!(
            check_serve_address(&cfg).await.is_err(),
            "allow_remote does not make a shared token sufficient"
        );

        // Loopback, which is every deployment today, is untouched; and jwt
        // is what an address other machines can reach is for.
        cfg.allow_remote = false;
        cfg.listen = "127.0.0.1:7375".into();
        check_serve_address(&cfg).await.expect("loopback is fine");
        cfg.listen = "0.0.0.0:9000".into();
        cfg.auth = AuthMode::Jwt;
        check_serve_address(&cfg)
            .await
            .expect("jwt proves who the caller is");
    }

    /// The listener is the caller's (plan A1). The factory installs the
    /// channel it was handed rather than opening one of its own, so the
    /// caller's handle is still alive — and shared — once the engine is up.
    #[tokio::test]
    async fn build_engine_takes_its_serve_channel_from_the_caller() {
        let root = tempfile::tempdir().expect("tempdir");
        let listener = nschannel_tcp::TcpChannel::bind_shared("127.0.0.1:0", "t".into(), 4, false)
            .await
            .expect("the caller's listener");
        let addr = listener.local_addr();
        let channel = bot_channel_of(&listener).await;
        let set = serve_fixture(root.path(), addr, &["acme"]);
        assert_eq!(
            Arc::strong_count(&channel),
            1,
            "only the caller holds it yet"
        );

        let built = build_engine(
            &set[0],
            Mode::Serve {
                channel: channel.clone(),
                addr,
                store: shared_store(&set),
            },
            None,
        )
        .await
        .expect("the bot's engine");

        assert_eq!(Arc::strong_count(&built.engine), 1);
        assert!(
            Arc::strong_count(&channel) > 1,
            "the engine holds the caller's channel, not one it bound itself"
        );
    }

    /// Plan B2. What a dispatcher needs is an `Arc<Engine>`, the channel
    /// that engine reads and its slot count, and the factory is the one
    /// place all three are already in hand. Handing them back means the
    /// caller drives the engine through a handle it keeps, instead of
    /// taking the engine back out of its `Arc` first - the unwrap that
    /// panicked the moment a second handle existed, which is exactly what
    /// `serve` holds.
    ///
    /// The clone held across the whole run is the proof.
    #[tokio::test]
    async fn the_cli_runs_its_dispatcher_from_an_arc_it_still_holds() {
        // Closed before the first read, so the dispatcher built here ends
        // on its own.
        struct ClosedChannel;
        #[async_trait::async_trait]
        impl Channel for ClosedChannel {
            async fn recv(&self) -> Result<nscore::Incoming, nscore::ChannelError> {
                Err(nscore::ChannelError::Closed)
            }
            async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), nscore::ChannelError> {
                Ok(())
            }
        }

        let root = tempfile::tempdir().expect("tempdir");
        let addr: SocketAddr = "127.0.0.1:9".parse().expect("a fixture address");
        let mut set = serve_fixture(root.path(), addr, &["acme"]);
        // Not either default, so a hard-coded slot count cannot pass for it.
        // Both knobs, because which one a build reads is its mode's (B6) and
        // what is asserted below is that the bot's own number comes back.
        set[0].app.engine.worker_slots = 3;
        set[0].app.engine.serve_worker_slots = 3;
        let channel: Arc<dyn Channel> = Arc::new(ClosedChannel);

        let built = build_engine(
            &set[0],
            Mode::Serve {
                channel: channel.clone(),
                addr,
                store: shared_store(&set),
            },
            None,
        )
        .await
        .expect("the bot's engine");

        assert!(
            Arc::ptr_eq(&built.channel, &channel),
            "the dispatcher must read the very channel the engine was built on"
        );
        assert_eq!(built.worker_slots, 3, "this bot's own slot count");

        // The handle the caller keeps - `serve` keeps one per bot.
        let held = built.engine.clone();
        nsengine::dispatch::Dispatcher::new(built.engine, built.channel, built.worker_slots)
            .run()
            .await
            .expect("a closed channel ends the run");
        assert_eq!(
            Arc::strong_count(&held),
            1,
            "the run is over and the caller's handle outlived it"
        );
    }

    /// Why the bind moved out: one engine per bot, in one process. The
    /// factory binding for itself would reach for the same socket a second
    /// time and fail with `StartupError::Serve`, so the fixture points both
    /// bots at the address the caller has already taken.
    #[tokio::test]
    async fn build_engine_no_longer_binds_a_socket() {
        let root = tempfile::tempdir().expect("tempdir");
        let listener = nschannel_tcp::TcpChannel::bind_shared("127.0.0.1:0", "t".into(), 4, false)
            .await
            .expect("the caller's listener");
        let addr = listener.local_addr();
        let channel = bot_channel_of(&listener).await;
        let set = serve_fixture(root.path(), addr, &["acme", "beta"]);
        assert_eq!(set.len(), 2);

        for bot in &set {
            build_engine(
                bot,
                Mode::Serve {
                    channel: channel.clone(),
                    addr,
                    store: shared_store(&set),
                },
                None,
            )
            .await
            .unwrap_or_else(|e| panic!("{} could not be built: {e}", bot.id));
        }
    }

    /// A cap the idle pass never sees is not a cap. Driver B runs between
    /// turns on its own timer and spends real requests, so a metered run
    /// turns it off entirely rather than hoping the quiet never comes.
    #[test]
    fn a_metered_run_installs_no_idle_evolution_pass() {
        assert!(idle_pass_allowed(None, true), "the unmetered run keeps it");
        assert!(!idle_pass_allowed(Some(60), true));
        assert!(!idle_pass_allowed(Some(0), true));
        // And evolution being off still wins, metered or not.
        assert!(!idle_pass_allowed(None, false));
        assert!(!idle_pass_allowed(Some(60), false));
    }

    /// Two bots, one config, one process: each engine is built from its own
    /// `[[bots]]` entry, so each gets its own persona and its own HTTP tool,
    /// and both share `[store]` (S3). The base's own
    /// persona reaches neither.
    #[tokio::test]
    async fn factory_builds_two_bots_with_different_personas_and_tools() {
        let root = tempfile::tempdir().expect("tempdir");
        let store = |id: &str| root.path().join(format!("ns-{id}.sqlite"));
        // Ollama is the local provider: a key resolves without one being
        // exported, so nothing here reaches for a network or a secret.
        let mut base = format!(
            "[llm]\nprovider = \"ollama\"\n\
             [persona]\ntext = \"the shared persona\"\n\
             [store]\npath = {:?}\n\
             [evolution]\nlearned_path = {:?}\nledger_path = {:?}\n",
            store("base").display().to_string(),
            root.path().join("learned.toml").display().to_string(),
            root.path().join("ledger.json").display().to_string()
        );
        // S3: each bot's own tool comes from a module it names; inline components are shared.
        let modules = root.path().join(crate::bots::MODULE_DIR);
        std::fs::create_dir(&modules).expect("modules dir");
        for (id, persona, tool) in [
            ("acme", "acme's persona", "acme_orders"),
            ("beta", "beta's persona", "beta_tickets"),
        ] {
            std::fs::write(
                modules.join(format!("{id}.toml")),
                format!(
                    "[[http_component]]\nname = {tool:?}\n\
                     description = \"one bot's own tool\"\n\
                     url = \"https://example.invalid/{tool}\"\n\
                     side_effect = \"Pure\"\n\
                     args_schema = {{ type = \"object\" }}\n"
                ),
            )
            .expect("module");
            base.push_str(&format!(
                "[[bots]]\nid = {id:?}\npersona_text = {persona:?}\nmodules = [{id:?}]\n"
            ));
        }

        let set = crate::bots::load_bots(&base, root.path()).expect("two bots");
        assert_eq!(set.len(), 2);
        for t in &set {
            let tools = build_tools(&t.app, nscore::SchemaProfile::Full)
                .await
                .expect("the bot's tools");
            let names: Vec<&str> = tools.iter().map(|x| x.spec().name.as_str()).collect();
            // Its own tool, and not the other bot's.
            assert!(
                names.contains(&format!("{}_{}", t.id, tool_suffix(&t.id)).as_str()),
                "{names:?}"
            );
            assert_eq!(names.len(), 2, "the time tool plus its own: {names:?}");
            assert_eq!(t.app.persona.text, format!("{}'s persona", t.id));

            let built = build_engine(
                t,
                Mode::Cli {
                    session: format!("{}-s1", t.id),
                },
                None,
            )
            .await
            .expect("the bot's engine");
            // The engine is built and holds the only handle there is; what is
            // observable from here is that it opened the shared store. The
            // channel now returned alongside is a handle to the
            // channel, not to the engine, so the count is still one.
            assert_eq!(Arc::strong_count(&built.engine), 1);
            assert!(store("base").exists(), "both bots share [store]");
        }
    }

    /// The tool each fixture bot owns, by bot id.
    fn tool_suffix(id: &str) -> &'static str {
        match id {
            "acme" => "orders",
            _ => "tickets",
        }
    }

    /// The whole client hop, against an agent that records and touches
    /// nothing: every desktop action arrives, and a bad token is refused
    /// with the agent's reason rather than a hang.
    #[tokio::test]
    async fn a_configured_pointer_agent_becomes_every_harness_action() {
        use nspointer::agent::{bind, serve_listener, Agent, AgentConfig, Limits, Listen};
        use nspointer::platform::NullPlatform;
        use nspointer::{Rect, Screen, ScreenId, Screens};
        let platform = NullPlatform {
            screens: Some(Screens {
                screens: vec![Screen {
                    id: ScreenId::from("S1"),
                    bounds: Rect {
                        x: 0,
                        y: 0,
                        w: 1920,
                        h: 1080,
                    },
                    scale: 1.0,
                    primary: true,
                    label: "main".into(),
                }],
                state: 1,
            }),
            ..Default::default()
        };
        let cfg = AgentConfig {
            token: "t0k".into(),
            limits: Limits::default(),
        };
        let listener = bind(&cfg, &Listen::loopback(0)).await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let agent = Arc::new(Agent::new(platform, cfg));
        tokio::spawn(async move {
            let _ = serve_listener(agent, listener).await;
        });

        let tools = connect_pointer(&addr, "t0k", nscore::SchemaProfile::Full)
            .await
            .unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t.spec().name.as_str()).collect();
        assert_eq!(names.len(), 11, "{names:?}");
        assert!(names.contains(&"pointer_click") && names.contains(&"pointer_ui_read"));
        // The eleventh, and the reason this number is worth asserting at all:
        // a real agent connection is what proves the action is *registered*,
        // not merely described. It was described and not registered once.
        assert!(names.contains(&"pointer_ocr_find"), "{names:?}");

        let err = match connect_pointer(&addr, "wrong", nscore::SchemaProfile::Full).await {
            Err(e) => e,
            Ok(_) => panic!("a wrong token must be refused"),
        };
        assert!(err.contains("refused"), "{err}");
    }

    // ---- DS-7: the catalogue tools ----

    /// The shop key the fixture's `[datastore.source]` names. Since the
    /// owner's fallback (2026-12-01) the live check reads the shop with it
    /// when `[datastore.live_stock]` is absent, so startup needs it too.
    const SHOP_KEY: &str = "NS_TEST_SHOP_KEY_2026_12_01";

    /// A config whose `[datastore]` names `key_env` and points at `url`, read
    /// the way startup reads it: through the bot loader.
    fn with_datastore(root: &std::path::Path, id: &str, key_env: &str, url: &str) -> AppConfig {
        let mut set =
            crate::bots::load_bots(&datastore_config(id, key_env, url), root).expect("loads");
        set.remove(0).app
    }

    /// A config with that `[datastore]`, on the index prefix `id`, and one bot `id`.
    fn datastore_config(id: &str, key_env: &str, url: &str) -> String {
        format!(
            "[datastore]\nurl = {url:?}\nkey_env = {key_env:?}\nindex_prefix = {id:?}\n\
             [datastore.source]\nkind = \"prestashop\"\nurl = \"https://www.shop.example\"\n\
             key_env = {SHOP_KEY:?}\ncurrency = \"CZK\"\n\
             page_url = \"https://www.shop.example\"\n\
             [[bots]]\nid = {id:?}\n"
        )
    }

    fn tool_names(tools: &[Arc<dyn Tool>]) -> Vec<String> {
        tools.iter().map(|t| t.spec().name.clone()).collect()
    }

    /// DS-7 review, finding 2: `serve` checks the catalogue's keys before the
    /// bind, naming the variable, and a config without `[datastore]` needs
    /// none. S3: one `[datastore]` serves every bot, so it is checked once.
    #[test]
    fn serve_refuses_a_bot_whose_catalogue_keys_are_missing_before_the_bind() {
        let root = tempfile::tempdir().expect("tempdir");
        // S3: one config, its catalogue shared by both bots; acme is listed first.
        let config = format!(
            "{}[[bots]]\nid = \"beta\"\n",
            datastore_config("acme", "ACME_SEARCH", "http://127.0.0.1:1")
        );
        let set = crate::bots::load_bots(&config, root.path()).expect("loads");
        assert_eq!(set.len(), 2);
        let env = root.path().join(".env");
        let with = |names: &'static [&'static str]| {
            nsdatastore::Secrets::load(&env, |name| {
                names.contains(&name).then(|| "a-secret".to_string())
            })
            .expect("secrets")
        };
        let refused =
            |secrets: &nsdatastore::Secrets| match check_datastore_keys(&set[0].app, secrets) {
                Ok(()) => panic!("a missing key passed the check"),
                Err(e) => e.to_string(),
            };

        let err = refused(&with(&[]));
        assert!(err.contains("ACME_SEARCH"), "{err}");
        // The search key alone is not enough: the live check needs the shop's.
        let err = refused(&with(&["ACME_SEARCH"]));
        assert!(err.contains(SHOP_KEY), "{err}");
        assert!(check_datastore_keys(&set[0].app, &with(&["ACME_SEARCH", SHOP_KEY])).is_ok());

        let plain = tempfile::tempdir().expect("tempdir");
        let alone = crate::bots::load_bots("", plain.path()).expect("loads");
        assert!(check_datastore_keys(&alone[0].app, &with(&[])).is_ok());
    }

    /// The acceptance test for a missing key: startup stops, naming the
    /// variable, before anything is dialled.
    #[tokio::test]
    async fn a_datastore_whose_key_is_set_nowhere_stops_startup_naming_the_variable() {
        let root = tempfile::tempdir().expect("tempdir");
        // Never exported by anything: the name is this test's own.
        let cfg = with_datastore(
            root.path(),
            "acme",
            "NS_TEST_DATASTORE_KEY_UNSET_2026_12_01",
            "http://127.0.0.1:1",
        );
        let err = match build_tools(&cfg, nscore::SchemaProfile::Full).await {
            Ok(tools) => panic!("started without its key: {:?}", tool_names(&tools)),
            Err(e) => e.to_string(),
        };
        assert!(
            err.contains("NS_TEST_DATASTORE_KEY_UNSET_2026_12_01"),
            "{err}"
        );
        assert!(err.contains("[datastore]"), "{err}");
    }

    /// The service on a port nothing listens on: a warning, and the three
    /// tools are registered anyway.
    #[tokio::test]
    async fn build_tools_registers_the_three_catalogue_tools_even_when_the_service_is_down() {
        let root = tempfile::tempdir().expect("tempdir");
        std::env::set_var("NS_TEST_DATASTORE_KEY_SET_2026_12_01", "search-secret");
        std::env::set_var(SHOP_KEY, "shop-secret");
        let cfg = with_datastore(
            root.path(),
            "acme",
            "NS_TEST_DATASTORE_KEY_SET_2026_12_01",
            "http://127.0.0.1:1",
        );
        let tools = build_tools(&cfg, nscore::SchemaProfile::Full)
            .await
            .expect("an unreachable service is a warning");
        assert_eq!(
            tool_names(&tools),
            ["get_time", "search_products", "get_product", "search_info"]
        );
    }

    /// The tools read the indexes `[datastore] index_prefix` names (the
    /// fixture sets it to the bot's id).
    #[tokio::test]
    async fn the_catalogue_tools_search_the_bot_s_indexes() {
        let root = tempfile::tempdir().expect("tempdir");
        let cfg = with_datastore(root.path(), "acme", "ACME_SEARCH", "http://127.0.0.1:1");
        let ds = cfg.datastore.as_ref().expect("read");
        let secrets = nsdatastore::Secrets::load(&root.path().join(".env"), |name| {
            (name == "ACME_SEARCH" || name == SHOP_KEY).then(|| "search-secret".to_string())
        })
        .expect("secrets");
        let empty = serde_json::json!({ "hits": [], "estimatedTotalHits": 0 });
        let transport = Arc::new(nsdatastore::ScriptedTransport::new(vec![
            nsdatastore::ScriptedTransport::reply(200, empty.clone()),
            nsdatastore::ScriptedTransport::reply(200, empty.clone()),
            nsdatastore::ScriptedTransport::reply(200, empty.clone()),
            nsdatastore::ScriptedTransport::reply(200, empty),
        ]));
        let tools = datastore_tools(ds, &secrets, transport.clone())
            .await
            .expect("the tools");
        assert_eq!(
            tool_names(&tools),
            ["search_products", "get_product", "search_info"]
        );
        let ctx = nscore::ToolCtx {
            session: SessionId("s".into()),
            artifacts: None,
        };
        tools[0]
            .call(&serde_json::json!({ "query": "sluchátka" }), &ctx)
            .await
            .expect("an empty answer");
        tools[2]
            .call(&serde_json::json!({ "query": "reklamace" }), &ctx)
            .await
            .expect("an empty answer");
        let sent = transport.sent();
        // The startup probe: a search for no hits, on the bot's own index.
        assert_eq!(
            sent[0].body,
            Some(serde_json::json!({ "q": "", "limit": 0 }))
        );
        let paths: Vec<String> = sent.into_iter().map(|s| s.path).collect();
        assert_eq!(paths[0], "/indexes/acme_products/search");
        assert_eq!(paths[1], "/indexes/acme_products/search");
        assert_eq!(
            paths.last().map(String::as_str),
            Some("/indexes/acme_info/search")
        );
    }

    #[test]
    fn the_router_note_is_printed_only_for_a_catalogue_behind_the_router() {
        let root = tempfile::tempdir().expect("tempdir");
        let mut cfg = with_datastore(root.path(), "acme", "ACME_SEARCH", "http://127.0.0.1:1");
        let note = cfg.datastore_router_note().expect("router on by default");
        assert!(note.contains("chat-tier"), "{note}");
        assert!(note.contains("[router] enabled = false"), "{note}");
        cfg.router.enabled = false;
        assert_eq!(cfg.datastore_router_note(), None);
        let plain = AppConfig::default();
        assert_eq!(plain.datastore_router_note(), None);
    }

    /// S4d: the fact scope is the session id without its bot, so the channel and the customer
    /// stay in it; an id with no bot segment is its own scope.
    #[test]
    fn fact_scope_drops_the_bot_segment() {
        let scope = |id: &str| fact_scope(&SessionId(id.into())).to_string();
        assert_eq!(scope("sales/web/u1"), "web/u1");
        assert_eq!(scope("returns/web/u1"), "web/u1");
        assert_eq!(scope("local/shared/a/b"), "shared/a/b");
        assert_eq!(scope("sales/whatsapp/k3"), "whatsapp/k3");
        assert_eq!(scope("try-x"), "try-x");
    }

    /// S4d: serve maps a session to its customer's scope, the same for every bot; the terminal
    /// keeps every session in `global`.
    #[test]
    fn serve_scopes_facts_by_customer_and_the_terminal_by_global() {
        let serve = scope_mapping(true);
        let sid = |id: &str| SessionId(id.into());
        assert_eq!(serve(&sid("sales/web/u1")), "web/u1");
        assert_eq!(serve(&sid("sales/web/u1")), serve(&sid("returns/web/u1")));
        assert_ne!(serve(&sid("sales/web/u1")), serve(&sid("sales/web/u2")));
        let terminal = scope_mapping(false);
        assert_eq!(terminal(&sid("local/cli/cli")), "global");
        assert_eq!(terminal(&sid("local/cli/other")), "global");
    }

    /// S4d: in one store, what the sales bot learns about a customer the returns bot reads for
    /// the same customer on the same channel; another customer, or the same subject on another
    /// channel, reads nothing.
    #[tokio::test]
    async fn a_fact_one_bot_writes_is_read_by_another_for_the_same_customer() {
        use nscore::{Fact, MemoryStore};
        let root = tempfile::tempdir().expect("tempdir");
        let store = nsmemory_sqlite::SqliteStore::open(&root.path().join("ns.sqlite"))
            .expect("the store opens");
        let scope = |id: &str| fact_scope(&SessionId(id.into())).to_string();
        store
            .put_fact(Fact {
                key: "order.number".into(),
                value: serde_json::json!("A-1042"),
                scope: scope("sales/web/u1"),
                ..Fact::default()
            })
            .await
            .expect("the sales bot's write");

        let read = store
            .facts(&scope("returns/web/u1"), "")
            .await
            .expect("the returns bot's read");
        assert_eq!(read.len(), 1, "the returns bot sees the sales bot's fact");
        assert_eq!(read[0].key, "order.number");
        assert_eq!(read[0].value, serde_json::json!("A-1042"));

        for other in ["returns/web/u2", "returns/whatsapp/u1", "returns/shared/u1"] {
            let read = store.facts(&scope(other), "").await.expect("a read");
            assert!(read.is_empty(), "{other} must not see u1's web fact");
        }
    }
    /// S5b: the paid judge grades on config.toml's emitter account, not on the model a bot
    /// names for itself; a bot without its own model hands its emitter and key over unchanged.
    #[test]
    fn the_judge_runs_on_shared_llm_not_the_bot_s_model() {
        let dir = tempfile::tempdir().expect("tempdir");
        let text = "[llm]\nprovider = \"ollama\"\n[llm.emitter]\nmodel = \"shop-model\"\n\
                    [[bots]]\nid = \"returns\"\nmodel = \"mistral:mistral-small-latest\"\n\
                    [[bots]]\nid = \"plain\"\n";
        let bots = crate::bots::load_bots(text, dir.path()).expect("loads");
        let returns = role(&bots[0].app, Role::Emitter).expect("resolves");
        assert_eq!(
            returns.api_key_env, "MISTRAL_API_KEY",
            "the bot itself runs on Mistral"
        );
        let (judge, key) =
            judge_account(&bots[0].app, &returns, "mistral-key").expect("a local account");
        assert_eq!(judge.base_url_or_default(), "http://localhost:11434");
        assert_eq!(key, "local", "config.toml's key, not the bot's");
        let plain = role(&bots[1].app, Role::Emitter).expect("resolves");
        let (same, key) = judge_account(&bots[1].app, &plain, "its-key").expect("its own");
        assert_eq!(same.model, plain.model);
        assert_eq!(key, "its-key");
    }
}
