//! `ns-app admin`: the settings page. The page itself (its routes, assets, file stores and save
//! lock) is the `ns-admin` crate (one-process plan, C1); what stays here is what only the binary
//! can do: the test chat's engines ([`try_chat`]) and the process environment ([`secrets`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) mod secrets;
mod try_chat;

pub(crate) use nsadmin::keep_secrets_out_of_git;

/// Whether a variable counts as exported, as the page's reports ask it.
pub(crate) type IsSet = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// Serves the settings page until the process is stopped, with this binary's test-chat engines and
/// its view of the process environment, and no bots behind it ([`nsadmin::Standalone`]). Prints
/// the one URL that works. `ns-app admin`: the same two calls serve makes, [`bind`] and [`serve`],
/// one after the other. `from_env_file` is what `secrets::load_into_environment` returned.
pub(crate) async fn run(
    root: PathBuf,
    listen: &str,
    from_env_file: &BTreeSet<String>,
) -> Result<(), std::io::Error> {
    serve(
        bind(listen, &root, from_env_file).await?,
        root,
        Arc::new(crate::env::is_set),
        Arc::new(nsadmin::Standalone),
    )
    .await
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
