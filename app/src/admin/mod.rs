//! `ns-app admin`: the settings page. The page itself (its routes, assets, file stores and save
//! lock) is the `ns-admin` crate (one-process plan, C1); what stays here is what only the binary
//! can do: the test chat's engines ([`try_chat`]) and the process environment ([`secrets`]).

use std::path::PathBuf;
use std::sync::Arc;

pub(crate) mod secrets;
mod try_chat;

pub(crate) use nsadmin::keep_secrets_out_of_git;

/// Serves the settings page until the process is stopped, with this binary's test-chat engines and
/// its view of the process environment. Prints the one URL that works.
pub(crate) async fn run(root: PathBuf, listen: &str) -> Result<(), std::io::Error> {
    nsadmin::run(
        root,
        listen,
        Arc::new(try_chat::AppEngines),
        Arc::new(crate::env::is_set),
    )
    .await
}
