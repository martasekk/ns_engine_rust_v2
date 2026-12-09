//! What the configuration files say and want: the config model and its sections, parsed from `config.toml`.
//! A configuration layer beside the binary; it decides, and `ns-app` does (one-process plan, 3a).
pub mod bots;
pub mod config;
pub mod diff;
pub mod document;
pub mod flowlib;
pub mod save;
pub mod schema;
pub mod secrets;
pub mod wanted;

/// The one bot a process with no bot set is: `ns-app` on its own is
/// the bot called `local` (plan §2).
pub const DEFAULT_BOT: &str = "local";

/// What this crate refuses, one variant per part: the bot set's (one-process plan, A2) and the
/// platform decisions' (A4).
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    /// The bot set does not load.
    #[error(transparent)]
    Bot(#[from] bots::BotError),
    /// A semantic error in `config.toml` a platform decision found (a WhatsApp number claimed
    /// twice, numbers with no `[whatsapp]`, one Telegram token in two variables). The text is
    /// the one `ns-app` printed for it before A4.
    #[error("config.toml: {0}")]
    Config(String),
}
