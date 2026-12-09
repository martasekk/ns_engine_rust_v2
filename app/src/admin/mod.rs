//! `ns-app admin`: the settings page. The page itself (its routes, assets, file stores and save
//! lock) is the `ns-admin` crate (one-process plan, C1); what stays here is what only the binary
//! can do: the test chat's engines ([`try_chat`]) and the process environment ([`secrets`]).

use std::path::PathBuf;
use std::sync::Arc;

pub(crate) mod secrets;
mod try_chat;

pub(crate) use nsadmin::keep_secrets_out_of_git;

/// Serves the settings page until the process is stopped, with this binary's test-chat engines and
/// its view of the process environment. Prints the one URL that works. `ns-app admin`: the same two
/// calls serve makes, [`bind`] and [`serve`], one after the other.
pub(crate) async fn run(root: PathBuf, listen: &str) -> Result<(), std::io::Error> {
    serve(bind(listen).await?, root).await
}

/// Binds the page's loopback socket on `listen` without serving it yet (one-process plan C2a).
pub(crate) async fn bind(listen: &str) -> Result<nsadmin::Bound, std::io::Error> {
    nsadmin::bind(listen).await
}

/// Serves a bound page over the files under `root` until the process is stopped, printing its
/// link first.
pub(crate) async fn serve(bound: nsadmin::Bound, root: PathBuf) -> Result<(), std::io::Error> {
    bound
        .serve(
            root,
            Arc::new(try_chat::AppEngines),
            Arc::new(crate::env::is_set),
        )
        .await
}
