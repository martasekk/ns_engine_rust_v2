//! `ns-app admin`: the settings page. The page itself (its routes, assets, file stores and save
//! lock) is the `ns-admin` crate (one-process plan, C1); what stays here is what only the binary
//! can do: the test chat's engines ([`try_chat`]) and the process environment ([`secrets`]),
//! and the store its conversations and customers are read from ([`AdminHooks`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) mod secrets;
mod try_chat;

pub(crate) use nsadmin::keep_secrets_out_of_git;

/// Whether a variable counts as exported, as the page's reports ask it.
pub(crate) type IsSet = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Serves the settings page until the process is stopped, with this binary's test-chat engines and
/// its view of the process environment, and no bots behind it ([`AdminHooks`]: the store's
/// conversations when the store's file is there, opened once at start). Prints
/// the one URL that works. `ns-app admin`: the same two calls serve makes, [`bind`] and [`serve`],
/// one after the other. `from_env_file` is what `secrets::load_into_environment` returned.
pub(crate) async fn run(
    root: PathBuf,
    listen: &str,
    from_env_file: &BTreeSet<String>,
) -> Result<(), std::io::Error> {
    let bound = bind(listen, &root, from_env_file).await?;
    let hooks = Arc::new(AdminHooks::open(&root).await);
    serve(bound, root, Arc::new(crate::env::is_set), hooks).await
}

/// The standalone page's hooks (page plan 3j): [`nsadmin::Standalone`] for saves, the live view
/// and secrets, and the bots' store for the conversations and customers, when its file was there
/// at start.
pub(crate) struct AdminHooks {
    /// What the views read, or the sentence they answer instead (their `503`).
    store: Result<nsadmin::StoreViews, String>,
}

impl AdminHooks {
    /// Opens `[store] path` under `root` only if its file exists: a page that finds no store makes
    /// none, and never creates or migrates a database a bot did not make. A `config.toml` that is
    /// not TOML names no path, so then no store is opened either; a file with no `[store] path`
    /// names `ns.sqlite`, as serve reads it. Opened once: a store serve makes later is shown after
    /// `ns-app admin` restarts.
    pub(crate) async fn open(root: &Path) -> Self {
        // The file reads and the open block: off the runtime's threads.
        let root = root.to_path_buf();
        let store = tokio::task::spawn_blocking(move || open_store(&root))
            .await
            .unwrap_or_else(|e| {
                Err(format!(
                    "no conversations to show: the store's open failed: {e}"
                ))
            });
        Self { store }
    }
}

/// The views of the store under `root`, as [`AdminHooks::open`] says. Blocks.
fn open_store(root: &Path) -> Result<nsadmin::StoreViews, String> {
    let text = std::fs::read_to_string(root.join("config.toml")).unwrap_or_default();
    let Some(named) = store_path_of(&text) else {
        return Err(
            "no conversations to show: config.toml is not TOML, so it names no store".to_string(),
        );
    };
    let path = root.join(&named);
    if !path.is_file() {
        return Err(format!(
            "no conversations to show: there is no store at {named} yet (ns-app serve makes it \
             at its first start; restart ns-app admin then)"
        ));
    }
    // shortcut: the check and the open are two steps, so a file deleted between them is made
    // again (empty); upgrade to an open that refuses to create if that ever matters.
    match nsmemory_sqlite::SqliteStore::open(&path) {
        Ok(store) => {
            let store = Arc::new(store);
            Ok(nsadmin::StoreViews {
                index: store.clone(),
                memory: store,
            })
        }
        Err(e) => Err(format!(
            "no conversations to show: the store at {named} did not open: {e}"
        )),
    }
}

/// `[store] path` as `config.toml`'s text says it, read on its own as `[admin] listen` is: the
/// path when the key is a string, `ns.sqlite` when the text is TOML without it, `None` when the
/// text is not TOML.
fn store_path_of(toml_text: &str) -> Option<String> {
    let table = toml::from_str::<toml::Table>(toml_text).ok()?;
    let named = table
        .get("store")
        .and_then(|store| store.get("path"))
        .and_then(|path| path.as_str())
        .map(str::to_string);
    Some(named.unwrap_or_else(|| nssettings::config::StoreSection::default().path))
}

#[async_trait::async_trait]
impl nsadmin::ControlHooks for AdminHooks {
    async fn after_save(&self, what: nsadmin::Saved) -> nsadmin::Applied {
        nsadmin::Standalone.after_save(what).await
    }

    fn live(&self) -> nsadmin::LiveState {
        nsadmin::Standalone.live()
    }

    fn secrets(&self) -> nsadmin::SecretsMode {
        nsadmin::Standalone.secrets()
    }

    fn store(&self) -> Result<nsadmin::StoreViews, String> {
        self.store.clone()
    }
}

/// Binds the page's loopback socket on `listen` without serving it yet (one-process plan C2a),
/// with the page's token for `root` (C3): the exported one, else `.env`'s, else a new one.
pub(crate) async fn bind(
    listen: &str,
    root: &Path,
    from_env_file: &BTreeSet<String>,
) -> Result<nsadmin::Bound, std::io::Error> {
    nsadmin::bind(listen, root, exported_token(from_env_file)).await
}

/// Serves a bound page over the files under `root` until the process is stopped, printing its
/// link first. `is_set` says which variables count as exported; `hooks` is what the process does
/// with a save (one-process plan C2b).
pub(crate) async fn serve(
    bound: nsadmin::Bound,
    root: PathBuf,
    is_set: IsSet,
    hooks: Arc<dyn nsadmin::ControlHooks>,
) -> Result<(), std::io::Error> {
    bound
        .serve(
            root.clone(),
            Arc::new(try_chat::AppEngines::new(root, is_set.clone())),
            is_set,
            hooks,
        )
        .await
}

/// `ns-app admin-link` (one-process plan C3, Q3): the page's link for the folder `root`, on the
/// address `config_text`'s `[admin] listen` gives (its fallback when the text does not say or
/// does not parse), with the page's token, minted into `.env` when there is none. Starts nothing.
pub(crate) fn link(
    root: &Path,
    config_text: &str,
    from_env_file: &BTreeSet<String>,
) -> Result<String, nsadmin::TokenError> {
    let listen = nssettings::config::AdminSection::listen_of(config_text);
    let token = nsadmin::admin_token(root, exported_token(from_env_file).as_deref())?;
    Ok(nsadmin::admin_link(listen, &token))
}

/// The page's token as exported before the process started, which wins over `.env`'s (3e). A
/// value `.env` itself gave the process is not exported: the page reads that one from the file.
fn exported_token(from_env_file: &BTreeSet<String>) -> Option<String> {
    if secrets::is_fixed(from_env_file, nsadmin::ADMIN_TOKEN_VAR) {
        crate::env_value(nsadmin::ADMIN_TOKEN_VAR)
    } else {
        None
    }
}

#[cfg(test)]
pub(crate) mod tests;
