//! One-process plan C2a (3d; review S7; Q4, Q17): the settings page inside `ns-app serve`.
//!
//! Serve binds the page's socket first, before the config is loaded and before anything else can
//! fail, on `[admin] listen` (`127.0.0.1:7777` when the file does not say or is not TOML). Then:
//!
//! - **A failure a save can fix** (the config parse, the bot set, the `[engine]`, `[serve]`,
//!   platform and `[datastore]` checks; 3d's table): started from a terminal or with `--keep-up`,
//!   the page serves alone and no bot starts; unattended or with `--strict`, serve exits with the
//!   message and status it always had. The same rule, from the same flags, as a bot that does not
//!   build ([`super::on_refusal`]).
//! - **Every check passed**: the page serves beside the bots. A page that could not be bound (its
//!   port taken by a standalone `ns-app admin`) is one line, and the bots serve without it.
//!
//! Starting the bots after a save that fixes the files is C2b; until then the page-only mode says
//! a restart is needed.

use super::OnRefusal;
use std::convert::Infallible;
use std::path::PathBuf;

/// The settings page as serve's start holds it: bound and not yet served, or why it could not be
/// bound, with what the operator asked to happen to a start that fails (Q4).
pub(crate) struct ControlPlane {
    /// The page's socket, or the bind's error.
    page: Result<nsadmin::Bound, std::io::Error>,
    /// `[admin] listen` as it was read, for the line that says why the page is not there.
    listen: String,
    /// Whether a failure a save can fix keeps the page up or stops serve.
    on_refusal: OnRefusal,
}

impl ControlPlane {
    /// Binds the page on the `[admin] listen` that `config_text` gives, before that text is loaded
    /// as a config. A failure to bind is kept, not reported: what it means depends on whether the
    /// bots start.
    pub(crate) async fn bind(config_text: &str, on_refusal: OnRefusal) -> Self {
        let listen = nssettings::config::AdminSection::listen_of(config_text);
        let page = crate::admin::bind(&listen).await;
        Self {
            page,
            listen,
            on_refusal,
        }
    }

    /// A start that failed in a way a save can fix (3d, "page kept up"). Kept up with a bound
    /// page: the error, then a line saying no bot is started and a restart is needed after the
    /// fix, then the page alone until the process is stopped. Otherwise the error and exit 1, as
    /// serve has always stopped; kept up with no page, one more line says why nothing serves.
    pub(crate) async fn refuse(self, error: impl std::fmt::Display) -> Infallible {
        eprintln!("{error}");
        let bound = match (self.on_refusal, self.page) {
            (OnRefusal::KeepUp, Ok(bound)) => bound,
            (OnRefusal::KeepUp, Err(e)) => {
                eprintln!(
                    "ns-app serve: the settings page is not available either ([admin] listen = \
                     {:?}: {e}), so there is nothing to serve",
                    self.listen
                );
                std::process::exit(1)
            }
            (OnRefusal::Exit, _) => std::process::exit(1),
        };
        eprintln!(
            "ns-app serve: no bot is started. The settings page below serves alone (started from \
             a terminal, or --keep-up; --strict stops serve instead): fix the error above there \
             or in the files, then restart serve"
        );
        let stopped = serve_page(bound).await;
        eprintln!("ns-app serve: the settings page stopped: {stopped}");
        std::process::exit(1)
    }

    /// Every failure a save could fix has been passed: the page serves beside the bots, on a task
    /// of its own for the life of the process. A page that could not be bound is one line, and
    /// the bots serve without it (3d).
    pub(crate) fn serve_beside(self) {
        match self.page {
            Ok(bound) => {
                tokio::spawn(async move {
                    let stopped = serve_page(bound).await;
                    eprintln!(
                        "ns-app serve: the settings page stopped: {stopped}; the bots serve on"
                    );
                });
            }
            Err(e) => eprintln!(
                "ns-app serve: the settings page is not available ([admin] listen = {:?}: {e}); \
                 the bots serve without it",
                self.listen
            ),
        }
    }
}

/// Serves the bound page over the working directory, where `main` read `config.toml` and `.env`
/// from, as `ns-app admin` does. Returns why it stopped; it does not stop otherwise.
async fn serve_page(bound: nsadmin::Bound) -> std::io::Error {
    let root = PathBuf::from(".");
    crate::admin::keep_secrets_out_of_git(&root);
    match crate::admin::serve(bound, root).await {
        Ok(()) => std::io::Error::other("the settings listener ended"),
        Err(e) => e,
    }
}
