//! What the files and the keys want of the platform webhooks (WhatsApp plan W3, Telegram plan
//! T3): pure decisions over a loaded bot set, moved out of `ns-app`'s factory (one-process plan,
//! A4). Building an endpoint, opening it and spawning anything stay in `ns-app`.
//!
//! Nothing here reads the process environment: every key comes through `lookup`.

use crate::bots::BotConfig;
use crate::SettingsError;

/// What `config.toml` and the keys want of the WhatsApp webhook (WhatsApp plan W3): the start
/// and a reload both ask [`whatsapp_wanted`], so they cannot disagree. Deliberately not `Debug`:
/// the account holds both secrets.
pub enum Wanted {
    Open(WhatsAppOpen),
    Closed { why: WhyClosed },
}

/// An account ready to answer: what the adapter is built from.
pub struct WhatsAppOpen {
    pub account: nschannel_http::whatsapp::Account,
    /// The numbers routed, each to a bot this process runs.
    pub numbers: Vec<nschannel_http::whatsapp::Number>,
    /// Numbers whose bot this process does not run (Q4): refused until a restart.
    pub left_out: Vec<nschannel_http::whatsapp::Number>,
    pub verify_token: String,
    pub graph_version: String,
}

impl WhatsAppOpen {
    /// The adapter for these numbers and keys.
    pub fn adapter(self) -> nschannel_http::whatsapp::WhatsApp {
        nschannel_http::whatsapp::WhatsApp::new(self.account, self.numbers, self.verify_token)
            .with_graph_version(self.graph_version)
    }
}

/// Why the WhatsApp webhook is closed. The texts are the ones serve printed before W3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WhyClosed {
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
pub fn whatsapp_wanted(
    set: &[BotConfig],
    http: &crate::config::HttpSection,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Wanted, SettingsError> {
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
pub enum Reload<W = Wanted> {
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
pub fn whatsapp_on_reload(
    config_text: &str,
    root: &std::path::Path,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Reload {
    platforms_on_reload(config_text, root, running, lookup).whatsapp
}

/// The account (or why it is not ready) and the numbers, each with the bot that lists it.
pub type WhatsAppSetup = (
    Result<nschannel_http::whatsapp::Account, WhyClosed>,
    Vec<nschannel_http::whatsapp::Number>,
);

/// The deployment's one WhatsApp account, from the shared `[whatsapp]` secrets
/// (`set[0]`'s copy: every bot parses the same config.toml), and each number a
/// bot lists, routed to that bot. `None` when no bot lists a number. The account is `Err` with
/// the reason when a secret it needs is unset; the numbers are checked either way.
pub fn whatsapp_account(
    set: &[BotConfig],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<WhatsAppSetup>, SettingsError> {
    let Some(first) = set.iter().find(|t| !t.whatsapp_numbers.is_empty()) else {
        return Ok(None);
    };
    let Some(cfg) = set.first().and_then(|t| t.app.whatsapp.as_ref()) else {
        return Err(SettingsError::Config(format!(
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
                return Err(SettingsError::Config(format!(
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
pub enum TelegramWanted {
    Open(TelegramOpen),
    Closed { why: TelegramClosed },
}

/// The Telegram bots ready to answer, and where Telegram is to deliver.
pub struct TelegramOpen {
    /// Every running bot whose token is set.
    pub bots: Vec<nschannel_http::telegram::TelegramBot>,
    /// Running bots that name a variable which is unset: `(bot, variable)`. Not answered until
    /// it is set.
    pub unset: Vec<(String, String)>,
    /// Bots that name a token but that this process does not run (as WhatsApp's Q4): left out
    /// until a restart.
    pub left_out: Vec<String>,
    /// `<public_url>/hooks/telegram`.
    pub webhook_url: String,
    pub api_base: String,
}

impl TelegramOpen {
    /// The adapter for these bots.
    pub fn adapter(&self) -> nschannel_http::telegram::Telegram {
        nschannel_http::telegram::Telegram::new(self.bots.clone())
            .with_api_base(self.api_base.clone())
    }
}

/// Why the Telegram webhook is closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramClosed {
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
pub fn telegram_wanted(
    set: &[BotConfig],
    http: &crate::config::HttpSection,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<TelegramWanted, SettingsError> {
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
            return Err(SettingsError::Config(format!(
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
pub fn telegram_on_reload(
    config_text: &str,
    root: &std::path::Path,
    running: &[String],
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Reload<TelegramWanted> {
    platforms_on_reload(config_text, root, running, lookup).telegram
}

/// What a reload does with each platform's webhook.
pub struct Reloads {
    pub whatsapp: Reload,
    pub telegram: Reload<TelegramWanted>,
}

/// Both webhooks as `config_text` (`config.toml` as it is now) and the keys want them, for a
/// process that runs the bots in `running`, from one load of the bots (Telegram plan 3e; the
/// watch calls it on a file change).
///
/// A config that does not load keeps both as they are, said by each. One exception, WhatsApp
/// plan W3: `[whatsapp]` left with no number closes WhatsApp, and Telegram is kept, because the
/// file as a whole did not load.
pub fn platforms_on_reload(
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

/// The variables WhatsApp's keys are read from: `[whatsapp]`'s access token and app secret, and
/// `[http]`'s verification token. Empty when no bot lists a number.
pub fn whatsapp_key_names(set: &[BotConfig], http: &crate::config::HttpSection) -> Vec<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
