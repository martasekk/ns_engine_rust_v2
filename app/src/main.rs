#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, removed crate by crate in Phase 1
mod admin;
mod budget;
mod cli;
mod clients;
mod config;
mod eval;
mod factory;
mod flowlib;
mod grade;
mod models;
mod recall_eval;
mod serve;
mod tenant;

// The names `factory.rs` knows the client plumbing under: it asks the crate
// root for both, and a split is not a reason to rewrite its imports.
pub(crate) use clients::{client_for, env_override};

use config::AppConfig;

/// The one tenant a process with no tenant set is: `ns-app` on its own is
/// the company called `local` (multi-tenant plan §2).
pub(crate) const DEFAULT_TENANT: &str = "local";

/// What was asked for, in the order it has to be asked in: a subcommand
/// that answers and stops, `serve`, or the terminal.
#[tokio::main]
async fn main() {
    // The values for the variables the config names, if `ns-app admin` has
    // been used to write any. Before anything reads a key, and never over an
    // exported one: an operator who ran `export` has said what they meant.
    admin::secrets::load_into_environment(std::path::Path::new("."));
    let cfg_text = std::fs::read_to_string("config.toml").unwrap_or_default();
    let mut cfg = match AppConfig::parse(&cfg_text) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("config.toml: {e}");
            std::process::exit(1);
        }
    };
    // A swap without editing config: NS_PROVIDER=ollama ns-app.
    cfg.llm
        .apply_overrides(env_override("NS_PROVIDER"), env_override("NS_MODEL"));
    let cfg = cfg;
    // M10 T1.3: resolved once, here, because every subcommand that prices or
    // sends a tool array has to price or send the same one.
    let schema_profile = match cfg.llm.schema_profile() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    // M10 T2.3, resolved here for the same reason: an unreadable depth is a
    // startup error, not a turn that silently runs at the default.
    if let Err(e) = cfg.router.depth() {
        eprintln!("{e}");
        std::process::exit(1);
    }
    let args: Vec<String> = std::env::args().collect();

    // `ns-app admin [host:port]`: the settings page. Before `run_oneshot`
    // and before the tenant set, because the whole point of it is the
    // config that does not load yet — a page that refused to open until the
    // config was already right would be no help at all.
    if args.get(1).map(String::as_str) == Some("admin") {
        let listen = args
            .get(2)
            .cloned()
            .unwrap_or_else(|| "127.0.0.1:7777".into());
        let root = std::path::PathBuf::from(".");
        admin::keep_secrets_out_of_git(&root);
        if let Err(e) = admin::run(root, &listen).await {
            eprintln!("{e}");
            std::process::exit(1);
        }
        return;
    }

    // A `tenants/` folder stops everything that runs the config (single-company plan, S3): serve,
    // the terminal, `token` and `evolve`. Not `admin` above, whose company pages still edit it, and
    // not the read-only one-shot subcommands. Refused below, before the bots are loaded.
    let refuse_legacy_tenants = || {
        if let Err(e) = tenant::refuse_legacy_tenants(std::path::Path::new(".")) {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };

    // Every subcommand that answers out of a local log or a local config
    // and then stops. The live session below is what is left when none of
    // them was asked for.
    if cli::run_oneshot(&args, &cfg, schema_profile).await {
        return;
    }

    // `ns-app serve`: the chat assembly below, on the TCP channel instead of
    // stdin (multi-conversation plan Phase 3). Not a separate path — the
    // harness is built exactly as for the chat, and the flag is consulted
    // at the points that differ: the channel, the fact scope, the banner.
    let serve = args.get(1).map(String::as_str) == Some("serve");

    // The bots `config.toml` configures (single-company plan, S3). With no
    // `[[bots]]` that is one bot called `local` built from `config.toml`
    // alone, which is this process exactly as it was; a bot that will not
    // load is refused by name here rather than at the first turn.
    //
    // Read before the flags because `token` is a subcommand of the *set*
    // rather than of a session, and flag parsing would otherwise refuse its
    // arguments before the set had been looked at.
    refuse_legacy_tenants();
    let set = tenant::load_bots(&cfg_text, std::path::Path::new(".")).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });

    // `ns-app evolve [--bot ID] [--dry-run] [--spend]`: the idle pass by hand, for one bot (S3):
    // the one `--bot` names, or the first, picked as the terminal picks it.
    if args.get(1).map(String::as_str) == Some("evolve") {
        let (bot, flags) = cli::take_bot_flag(&args[2..]).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2);
        });
        let mut bot = serve::pick_bot(set, bot.as_deref()).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(1);
        });
        // The same swap the terminal gets: NS_PROVIDER=ollama ns-app evolve.
        bot.app
            .llm
            .apply_overrides(env_override("NS_PROVIDER"), env_override("NS_MODEL"));
        std::process::exit(cli::evolve(&bot, &flags, schema_profile).await);
    }

    // `ns-app token <tenant>`: a credential for one of this working
    // directory's companies, printed and nothing else. Here rather than in
    // `run_oneshot` because it is the first subcommand that needs the tenant
    // set — a company's signing key is its own, and the set is what holds it.
    if args.get(1).map(String::as_str) == Some("token") {
        match cli::mint_token(&set, &args[2..]) {
            // Alone on stdout, so `TOKEN=$(ns-app token acme)` is the whole
            // of using it.
            Ok(token) => println!("{token}"),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
        return;
    }

    // M12 T6.1: the metered-session flags. `serve` takes its session ids
    // from its clients, so only the ceiling means anything there.
    let flags_from = if serve { 2 } else { 1 };
    // S3: `--bot <id>` picks the terminal's bot; `serve` runs every bot.
    let (bot, flags) =
        cli::take_bot_flag(&args[flags_from.min(args.len())..]).unwrap_or_else(|e| {
            eprintln!("{e}");
            std::process::exit(2);
        });
    if serve && bot.is_some() {
        eprintln!("`ns-app serve` runs every bot in config.toml; --bot is for the terminal");
        std::process::exit(2);
    }
    let (max_requests, cli_session) = match cli::parse_repl_args(
        &flags,
        env_override("NS_MAX_REQUESTS"),
        env_override("NS_SESSION"),
    ) {
        Ok(parsed) => parsed,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };

    // `serve` is the whole set: one socket, and every company's engine built
    // at startup (single-company plan, S1). The terminal below runs one bot, one
    // dispatcher: the one `--bot` names, or the first (S3).
    if serve {
        serve::serve_shard(set, max_requests).await;
        return;
    }
    let mut tenant = serve::pick_bot(set, bot.as_deref()).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(1);
    });
    // The same swap the base config gets: NS_PROVIDER=ollama ns-app.
    tenant
        .app
        .llm
        .apply_overrides(env_override("NS_PROVIDER"), env_override("NS_MODEL"));
    let tenant = tenant;
    let mode = factory::Mode::Cli {
        session: cli_session,
    };
    let built = factory::build_engine(&tenant, mode, max_requests)
        .await
        .unwrap_or_else(|e| e.exit());
    // Exactly the dispatcher `Engine::run` built for itself (`crates/engine`,
    // `turn/run.rs`): the engine, its channel, its slot count, and the
    // default `Fatal` failure policy. Built here instead so the engine stays
    // in an `Arc`, as `serve` holds it (plan B2) - taking it back out would
    // panic the moment a second handle existed.
    let dispatcher =
        nsengine::dispatch::Dispatcher::new(built.engine, built.channel, built.worker_slots);
    match dispatcher.run().await {
        Ok(()) => {}
        // M12 T6.1: the ceiling this run was given, reached. A stop by
        // arrangement rather than a failure, but non-zero all the same, so a
        // script driving the session can tell it ended early.
        Err(nsengine::turn::EngineError::RequestCap { spent, cap }) => {
            eprintln!("request cap {cap} reached after {spent} requests; stopping");
            std::process::exit(3);
        }
        Err(e) => eprintln!("engine stopped: {e}"),
    }
}
