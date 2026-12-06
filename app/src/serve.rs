//! `ns-app serve`: how many companies this process runs, and the socket
//! they arrive on.
//!
//! One listener, every configured engine built at startup, and one refusal
//! ([`one_tenant`]) that the terminal shares.

use crate::clients::check_trace_dir;
use crate::{env_override, factory, tenant};
use nsengine::dispatch::{Dispatcher, TurnFailure};
use nsengine::turn::EngineError;
use std::sync::Arc;

/// The one tenant this process runs, out of the set the working directory
/// resolved to, or the message to print and stop on.
///
/// Two refusals, and neither is a fallback. More than one tenant is a shard,
/// which is `ns-app serve`; the terminal is one
/// person at one company. *None* is a `tenants/` directory
/// holding no overlay at all — a `README.md` in there, or the overlays moved
/// aside for a moment — and running it under the base config would put a
/// company's traffic on the shared persona and the shared store, which is
/// exactly what a missing overlay is already refused for
/// (`TenantError::Missing`). An operator who wants the base config deletes
/// the directory; one who left it empty by accident is told so.
pub(crate) fn one_tenant(
    mut set: Vec<tenant::TenantConfig>,
) -> Result<tenant::TenantConfig, String> {
    if set.is_empty() {
        return Err(format!(
            "{}/ holds no overlay — a tenant is its overlay, so an empty directory is refused \
             rather than run on the base config. Remove the directory to serve config.toml \
             alone.",
            tenant::TENANT_DIR
        ));
    }
    if set.len() > 1 {
        let ids: Vec<&str> = set.iter().map(|t| t.id.as_str()).collect();
        return Err(format!(
            "{} tenants are configured ({}) - the terminal is one person at one company, so it \
             serves one tenant; `ns-app serve` is what hosts a set.",
            set.len(),
            ids.join(", ")
        ));
    }
    Ok(set.remove(0))
}

/// `ns-app serve`: one listener, and every configured engine built before the
/// first message (single-company plan, step S1).
///
/// Every engine this process runs is named in its config, so each is built
/// at startup: a config mistake stops the start instead of a customer's first
/// turn. Each engine gets its own dispatcher on its own hub queue, and one
/// `ShardSlots` caps the turns running at once across all of them. Startup
/// also owns everything a mistake should be loud about while the port is
/// still free - the trace directory, the ceiling, the listen address, the key
/// table - and the socket itself, which is one for the whole process.
pub(crate) async fn serve_shard(mut set: Vec<tenant::TenantConfig>, max_requests: Option<u32>) {
    if set.is_empty() {
        // The same refusal the terminal gives, for the same reason: a
        // company is its overlay, and an empty directory is not one.
        match one_tenant(set) {
            Err(e) => eprintln!("{e}"),
            Ok(_) => unreachable!("an empty set holds no tenant"),
        }
        std::process::exit(1);
    }
    for tenant in &mut set {
        // Serving is the multi-tenant shape even at one tenant, so the wire
        // trace is per tenant (plan H10): NS_TRACE names a directory and
        // each company writes its own file in it. Refused here, at startup,
        // rather than on the first request.
        if let Err(e) = check_trace_dir(&tenant.id) {
            eprintln!("{e}");
            std::process::exit(1);
        }
        // The same swap the base config gets: NS_PROVIDER=ollama ns-app.
        tenant
            .app
            .llm
            .apply_overrides(env_override("NS_PROVIDER"), env_override("NS_MODEL"));
    }
    // `[serve]` and the shard ceiling are process-owned
    // (`tenant::PROCESS_OWNED`), so any member's copy is the process's.
    let process = &set[0];
    // Plan B6: the ceiling on turns running at once across every tenant this
    // process hosts - the shard's, not a company's. Read before the bind, so
    // a typo is refused while the port is still free.
    let shard = nsengine::dispatch::ShardSlots::new(
        process
            .app
            .engine
            .shard_worker_slots()
            .unwrap_or_else(|e| factory::StartupError::Config(e).exit()),
    );
    let serve_cfg = &process.app.serve;
    // Shared auth off loopback is refused here rather than at the bind
    // (plan A6): the port is still free, and the message names the config
    // key instead of the socket.
    if let Err(e) = factory::check_serve_address(serve_cfg).await {
        e.exit()
    }
    // Which resolver the listener decides identity with is the whole of
    // `[serve] auth`, now over the whole set: a token minted by one company
    // reaches that company's engine and no other. A missing token, an
    // unnamed signing key, or one shared token asked to stand for several
    // companies is refused before the socket.
    let auth = match factory::shard_resolver(&set) {
        Ok(auth) => auth,
        Err(e) => e.exit(),
    };
    // Every way in meets at one hub: a company's queue is filled by its
    // sockets, its browser windows and its platform webhooks alike, and its
    // engine drains that one queue rather than one per transport. It is also
    // the shutdown — the last way in closed, not the first.
    let hub = nschannel_hub::Hub::new();
    // The platforms this shard answers webhooks for, read while the ports
    // are still free: a company whose WhatsApp secrets are missing is a
    // named refusal here rather than one that fails every delivery Meta
    // sends it.
    let platforms = match factory::shard_platforms(&set, &process.app.http) {
        Ok(platforms) => platforms,
        Err(e) => e.exit(),
    };
    if !platforms.is_empty() && !process.app.http.enabled() {
        factory::StartupError::Config(
            "a [whatsapp] account is configured but [http] listen is empty: a platform has \
             nowhere to deliver to"
                .into(),
        )
        .exit()
    }
    // Every company's catalogue keys, also while the ports are free, so a
    // missing key is refused by name instead of failing a build below.
    if let Err(e) = factory::datastore_secrets()
        .and_then(|secrets| factory::shard_datastore_keys(&set, &secrets))
    {
        e.exit()
    }
    // Every company's queue before either way in serves: an ingress refuses
    // a message for a company with no queue, so a queue opened after the
    // bind would turn away whoever spoke first.
    let mut channels = Vec::with_capacity(set.len());
    for tenant in &set {
        let Some(channel) = open_channel(&hub, &tenant.id) else {
            factory::StartupError::Serve(format!("the hub closed before {} could start", tenant.id))
                .exit()
        };
        channels.push(channel);
    }
    // One socket serves the whole process, so the bind is the caller's and
    // not the factory's (plan A1): a shard building one engine per company
    // would otherwise reach for the same address once per tenant.
    let listener = match nschannel_tcp::TcpChannel::bind_on(
        hub.clone(),
        &serve_cfg.listen,
        auth.clone(),
        serve_cfg.max_connections,
        serve_cfg.allow_remote,
        std::time::Duration::from_millis(serve_cfg.hello_timeout_ms),
    )
    .await
    {
        Ok(listener) => listener,
        Err(e) => factory::StartupError::Serve(e.to_string()).exit(),
    };
    let addr = listener.local_addr();
    // The second way in, and only if it was asked for: a config written
    // before `[http]` existed opens the socket alone, exactly as it did.
    let http = if process.app.http.enabled() {
        let cfg = http_config(&process.app.http);
        match nschannel_http::HttpChannel::bind_on(hub.clone(), cfg, auth, platforms).await {
            Ok(http) => {
                eprintln!(
                    "http: chat windows, requests and platform webhooks on {}",
                    http.local_addr()
                );
                Some(http)
            }
            Err(e) => factory::StartupError::Serve(e.to_string()).exit(),
        }
    } else {
        None
    };
    // Every engine now, while a mistake can still stop the start: a build that
    // fails here is a config error, refused by name. The listeners are already
    // up, so a message sent meanwhile waits in its company's queue.
    let mut runs = tokio::task::JoinSet::new();
    for (tenant, channel) in set.iter().zip(channels) {
        let built = match factory::build_engine(
            tenant,
            factory::Mode::Serve { channel, addr },
            max_requests,
        )
        .await
        {
            Ok(built) => built,
            Err(e) => e.exit(),
        };
        // Serve's policy: one session's failure ends that session, and what
        // ends a dispatcher is decided in `run_all`.
        let run = Dispatcher::with_failure_policy(
            built.engine,
            built.channel,
            built.worker_slots,
            TurnFailure::Isolate,
        )
        .with_shard_slots(shard.clone())
        .run();
        let id = tenant.id.clone();
        runs.spawn(async move { (id, run.await) });
    }
    let outcome = run_all(runs).await;
    // Held until every dispatcher is done: each is a way in, and dropping the
    // last of them is what shuts the hub down.
    drop(listener);
    drop(http);
    if let Err(stop) = outcome {
        eprintln!("engine stopped: {stop}");
        std::process::exit(stop.code());
    }
}

/// This company's queue in the hub, made at startup, and the channel its
/// engine drains it through. `None` once the hub is closed or when the
/// company's queue was already opened.
fn open_channel(hub: &nschannel_hub::Hub, tenant: &str) -> Option<Arc<dyn nscore::Channel>> {
    let channel = hub.open(tenant)?;
    Some(channel as Arc<dyn nscore::Channel>)
}

/// Why `serve` stopped.
#[derive(Debug)]
enum RunStop {
    /// An engine's dispatcher ended with an error:
    /// - a store error (every engine here writes to a store on one disk);
    /// - a failed session task, which `Isolate` reports as a channel error;
    /// - `max_requests` reached.
    ///
    /// Any of these ends the process. A capped engine left running would keep
    /// accepting messages it never answers, and its stuck connections would
    /// use up `[serve] max_connections` for every company.
    Engine { tenant: String, error: EngineError },
    /// A dispatcher task panicked or was cancelled.
    Task(tokio::task::JoinError),
}

impl RunStop {
    /// The exit status: 3 for a metered run that reached its cap, as the
    /// terminal uses, so a script can tell it ended early; 1 for a failure.
    fn code(&self) -> i32 {
        match self {
            Self::Engine {
                error: EngineError::RequestCap { .. },
                ..
            } => 3,
            Self::Engine { .. } | Self::Task(_) => 1,
        }
    }
}

impl std::fmt::Display for RunStop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Engine { tenant, error } => write!(f, "{tenant}: {error}"),
            Self::Task(e) => write!(f, "a dispatcher task ended: {e}"),
        }
    }
}

/// Wait for every dispatcher. One that ends cleanly (the hub closed) is
/// waited past; the first that ends with an error, or whose task fails,
/// stops them all: returning drops the set, which aborts the rest.
async fn run_all(
    mut runs: tokio::task::JoinSet<(String, Result<(), EngineError>)>,
) -> Result<(), RunStop> {
    while let Some(done) = runs.join_next().await {
        match done {
            Ok((_, Ok(()))) => {}
            Ok((tenant, Err(error))) => return Err(RunStop::Engine { tenant, error }),
            Err(e) => return Err(RunStop::Task(e)),
        }
    }
    Ok(())
}

/// `[http]` as the channel crate wants it. A translation and nothing more,
/// except for one decision: `origins = ["*"]` is `Any`, because a widget a
/// customer embeds on their own site arrives from a domain this shard has
/// never been told about, and listing them all would be a deployment per
/// customer.
fn http_config(cfg: &crate::config::HttpSection) -> nschannel_http::HttpConfig {
    nschannel_http::HttpConfig {
        listen: cfg.listen.clone(),
        allow_remote: cfg.allow_remote,
        max_connections: cfg.max_connections,
        hello_timeout: std::time::Duration::from_millis(cfg.hello_timeout_ms),
        reply_timeout: std::time::Duration::from_millis(cfg.reply_timeout_ms),
        max_body: cfg.max_body_bytes,
        origins: if cfg.origins.iter().any(|o| o == "*") {
            nschannel_http::Origins::Any
        } else {
            nschannel_http::Origins::These(cfg.origins.clone())
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::trace_path;
    use crate::DEFAULT_TENANT;

    /// Write a tenant set under a scratch root and hand back the root.
    fn tenant_root(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join(tenant::TENANT_DIR)).expect("tenants dir");
        for (id, text) in files {
            std::fs::write(
                dir.path()
                    .join(tenant::TENANT_DIR)
                    .join(format!("{id}.toml")),
                text,
            )
            .expect("overlay");
        }
        dir
    }

    /// R1. A `tenants/` directory holding no overlay — a `README.md` in
    /// there, or the files moved aside for a moment — used to take the
    /// vector's first element and abort the process on an index panic. It is
    /// a refusal now, with the directory named, because running it on the
    /// base config would put a company on the shared persona and the shared
    /// store.
    #[test]
    fn an_empty_tenants_directory_does_not_panic() {
        let root = tenant_root(&[]);
        let set = tenant::load_set("", root.path(), DEFAULT_TENANT).expect("an empty set loads");
        assert!(set.is_empty(), "the directory holds no overlay");
        let err = match one_tenant(set) {
            Err(e) => e,
            Ok(t) => panic!("an empty tenants/ must be refused, not run as {:?}", t.id),
        };
        assert!(err.contains(tenant::TENANT_DIR), "{err}");

        // And the two cases either side of it are unchanged: one tenant is
        // that tenant, more than one is still refused for the terminal.
        let root = tenant_root(&[("acme", "")]);
        let set = tenant::load_set("", root.path(), DEFAULT_TENANT).expect("one overlay");
        assert_eq!(one_tenant(set).expect("one tenant").id, "acme");

        // Each names its own store, learned file and ledger, because a set
        // that shares any of the three is refused before it gets here.
        let root = tenant_root(&[
            (
                "acme",
                "[store]\npath = \"ns-acme.sqlite\"\n\
                 [evolution]\nlearned_path = \"l-acme.toml\"\nledger_path = \"g-acme.json\"\n",
            ),
            (
                "beta",
                "[store]\npath = \"ns-beta.sqlite\"\n\
                 [evolution]\nlearned_path = \"l-beta.toml\"\nledger_path = \"g-beta.json\"\n",
            ),
        ]);
        let set = tenant::load_set("", root.path(), DEFAULT_TENANT).expect("two overlays");
        let err = match one_tenant(set) {
            Err(e) => e,
            Ok(_) => panic!("two tenants must be refused"),
        };
        assert!(err.contains("acme") && err.contains("beta"), "{err}");
    }

    /// Chat-elements plan, CE-3, on the serve path: through the channel
    /// `serve` opens for a company, with the real hub behind it, a reply
    /// reaches the window whole: its elements and the company's labels, not
    /// the text fallback. (Was a registry test; the registry went in S1.)
    #[tokio::test]
    async fn a_companys_reply_reaches_the_window_with_its_elements() {
        use nscore::chat::{Choice, Element, ElementId, Labels, Reply, Shape};
        use nscore::{Incoming, SessionId};
        let hub = nschannel_hub::Hub::new();
        let _open = hub.ingress();
        let session = SessionId("acme/web/u1".into());
        let (_window, mut replies) = hub.attach(&session);
        let reply = Reply {
            text: "Mám pokračovat?".into(),
            elements: vec![Element {
                id: ElementId("2-1".into()),
                shape: Shape::Choices {
                    options: vec![
                        Choice {
                            id: "confirm".into(),
                            label: "Potvrdit".into(),
                        },
                        Choice {
                            id: "cancel".into(),
                            label: "Zrušit".into(),
                        },
                    ],
                },
            }],
        };
        let labels = Labels {
            confirm: "Potvrdit".into(),
            cancel: "Zrušit".into(),
            please_send: "Pošlete prosím".into(),
            ..Labels::default()
        };
        let channel = open_channel(&hub, "acme").expect("an open hub opens a channel");
        let tx = hub.sender_for("acme").expect("the queue serve opened");
        assert!(
            hub.hand_over(&tx, Incoming::text(session.clone(), "hi".into()))
                .await
        );
        let incoming = channel.recv().await.expect("the message arrives");
        channel
            .send_reply(&incoming.session, &reply, &labels)
            .await
            .expect("delivered");

        let out = tokio::time::timeout(std::time::Duration::from_secs(5), replies.recv())
            .await
            .expect("a reply in time")
            .expect("the window is held");
        assert_eq!(out.reply, reply, "the elements, not the text fallback");
        assert_eq!(out.labels, labels);
    }

    /// S1's failure policy: the first engine to stop with an error stops
    /// `serve`, whichever error it is, and the exit status says whether it
    /// was a cap (3) or a failure (1). An engine that ends cleanly does not.
    #[tokio::test]
    async fn the_first_engine_to_fail_stops_serve_with_its_status() {
        let mut runs = tokio::task::JoinSet::new();
        runs.spawn(async { ("clean".to_string(), Ok(())) });
        runs.spawn(async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            (
                "broken".to_string(),
                Err(EngineError::Channel("session task: cancelled".into())),
            )
        });
        runs.spawn(async {
            std::future::pending::<()>().await;
            ("idle".to_string(), Ok(()))
        });
        let stop = match tokio::time::timeout(std::time::Duration::from_secs(5), run_all(runs))
            .await
            .expect("run_all returns once an engine fails")
        {
            Err(stop) => stop,
            Ok(()) => panic!("a failed engine must stop serve"),
        };
        assert!(stop.to_string().starts_with("broken:"), "{stop}");
        assert_eq!(stop.code(), 1);

        let mut runs = tokio::task::JoinSet::new();
        runs.spawn(async {
            (
                "metered".to_string(),
                Err(EngineError::RequestCap { spent: 1, cap: 1 }),
            )
        });
        runs.spawn(async {
            std::future::pending::<()>().await;
            ("idle".to_string(), Ok(()))
        });
        let stop = match tokio::time::timeout(std::time::Duration::from_secs(5), run_all(runs))
            .await
            .expect("a capped engine stops serve too")
        {
            Err(stop) => stop,
            Ok(()) => panic!("a capped engine must stop serve"),
        };
        assert!(stop.to_string().starts_with("metered:"), "{stop}");
        assert_eq!(stop.code(), 3, "the terminal's status for a cap");
    }

    /// R2. The trace file is named for the tenant that was resolved, not for
    /// the id the process would have used had there been no overlay: a
    /// single `tenants/acme.toml` writes `acme.jsonl`. Labelling it before
    /// the set was loaded put acme's prompts in `local.jsonl`.
    #[test]
    fn a_tenants_trace_is_named_for_the_tenant_not_the_default() {
        let root = tenant_root(&[("acme", "")]);
        let set = tenant::load_set("", root.path(), DEFAULT_TENANT).expect("one overlay");
        let tenant = one_tenant(set).expect("one tenant");
        assert_ne!(tenant.id, DEFAULT_TENANT, "the overlay names it");

        let dir = root.path().join("trace");
        let named = trace_path(&dir.to_string_lossy(), Some(&tenant.id)).expect("a trace path");
        assert!(named.ends_with("acme.jsonl"), "{named}");
        let defaulted =
            trace_path(&dir.to_string_lossy(), Some(DEFAULT_TENANT)).expect("a trace path");
        assert_ne!(named, defaulted, "the default id is a different file");
    }
}
