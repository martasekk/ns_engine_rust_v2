//! `ns-app serve`: the bots this process runs, and the socket they arrive
//! on.
//!
//! One listener, every configured engine built at startup on one store, and
//! the terminal's choice of one bot ([`pick_bot`]).

use crate::clients::check_trace_dir;
use crate::{bots, env_override, factory};
// The restart harness builds its dispatcher the way serve's runtimes do.
#[cfg(test)]
use nsengine::dispatch::{Dispatcher, TurnFailure};
use nsengine::turn::EngineError;
use std::sync::Arc;

/// The one bot the terminal, `evolve` and `eval-recall --live` run, out of the
/// bots `config.toml` configures: the one `--bot` names, or the first when no
/// `--bot` was given (`--live` takes no `--bot` and refuses two bots first).
///
/// An unknown id is refused, listing the ids, rather than falling back to the
/// first: the operator asked for a bot that is not there. *None* cannot come
/// out of `bots::load_bots`, which always yields at least the bot `local`,
/// and is refused rather than indexed into.
pub(crate) fn pick_bot(
    set: Vec<bots::BotConfig>,
    wanted: Option<&str>,
) -> Result<bots::BotConfig, bots::BotError> {
    let ids: Vec<String> = set.iter().map(|t| t.id.clone()).collect();
    // `load_bots` always yields at least the bot `local`, so an empty set
    // only reaches here as "no such bot".
    let found = match wanted {
        Some(wanted) => set.into_iter().find(|t| t.id == wanted),
        None => set.into_iter().next(),
    };
    found.ok_or_else(|| bots::BotError::Bot {
        bot: wanted.unwrap_or_default().to_string(),
        detail: format!(
            "--bot names no configured bot - config.toml configures: {}",
            ids.join(", ")
        ),
    })
}

/// A start that failed in a way a save can fix: the settings page, handed back for the next try,
/// and why.
pub(crate) struct Refusal {
    /// Boxed: the page is large, and the `Ok` path is the common one.
    control: Box<ControlPlane>,
    error: String,
}

impl Refusal {
    fn new(control: ControlPlane, error: impl std::fmt::Display) -> Self {
        Self {
            control: Box::new(control),
            error: error.to_string(),
        }
    }
}

/// `ns-app serve`, from the reading of `config.toml` on (`args` as the process got them): the
/// start, and again after each save through the page that may fix a start that failed in a way
/// a save can fix (one-process plan C2a, C2b). [`ControlPlane::refuse`] decides whether such a
/// failure stops serve or waits for that save. Returns when serve has ended.
pub(crate) async fn run(args: &[String], on_refusal: OnRefusal, mut control: ControlPlane) {
    loop {
        match start(args, on_refusal, control).await {
            Ok(()) => return,
            Err(Refusal {
                control: page,
                error,
            }) => control = (*page).refuse(error).await,
        }
    }
}

/// One try at serve's start, as `main` made it before C2b: `config.toml` read and parsed, its
/// `[llm]` and router checked, the bots loaded, serve's flags read (a flag error exits 2, as
/// always), then [`serve_shard`]. A failure a save can fix is the `Err`, with the page.
async fn start(
    args: &[String],
    on_refusal: OnRefusal,
    control: ControlPlane,
) -> Result<(), Refusal> {
    let cfg_text = std::fs::read_to_string("config.toml").unwrap_or_default();
    let mut cfg = match crate::config::AppConfig::parse(&cfg_text) {
        Ok(c) => c,
        Err(e) => return Err(Refusal::new(control, format!("config.toml: {e}"))),
    };
    // A swap without editing config: NS_PROVIDER=ollama ns-app.
    cfg.llm
        .apply_overrides(env_override("NS_PROVIDER"), env_override("NS_MODEL"));
    // M10 T1.3 and T2.3: an unreadable schema profile or router depth is a startup error.
    if let Err(e) = cfg.llm.schema_profile() {
        return Err(Refusal::new(control, e));
    }
    if let Err(e) = cfg.router.depth() {
        return Err(Refusal::new(control, e));
    }
    let set = match bots::load_bots(&cfg_text, std::path::Path::new(".")) {
        Ok(set) => set,
        Err(e) => return Err(Refusal::new(control, e)),
    };
    // M12 T6.1: the metered-session flags; `serve` takes its session ids from its clients, so
    // only the ceiling means anything here. S3: `--bot` is for the terminal. Q17: `--keep-up`
    // and `--strict` were read before the config (C2a), and are taken out here.
    let exit_2 = |e: &dyn std::fmt::Display| -> ! {
        eprintln!("{e}");
        std::process::exit(2)
    };
    let (bot, flags) =
        crate::cli::take_bot_flag(&args[2.min(args.len())..]).unwrap_or_else(|e| exit_2(&e));
    if bot.is_some() {
        exit_2(&"`ns-app serve` runs every bot in config.toml; --bot is for the terminal");
    }
    let flags = take_start_flag(flags)
        .map(|(_, rest)| rest)
        .unwrap_or_else(|e| exit_2(&e));
    let (max_requests, _) = crate::cli::parse_repl_args(
        &flags,
        env_override("NS_MAX_REQUESTS"),
        env_override("NS_SESSION"),
    )
    .unwrap_or_else(|e| exit_2(&e));
    let from_env_file = control.env_file_names();
    serve_shard(set, max_requests, from_env_file, on_refusal, control).await
}

/// `ns-app serve`: one listener, and every configured engine built before the
/// first message (step S1).
///
/// Every engine this process runs is named in its config, so each is built
/// at startup: a config mistake stops the start instead of a customer's first
/// turn. Since one-process plan B4a a bot that does not build stops it only when
/// `on_refusal` says so (Q17); otherwise that bot is refused by name and the
/// others serve. Each engine gets its own dispatcher on its own hub queue, and one
/// `ShardSlots` caps the turns running at once across all of them. Startup
/// also owns everything a mistake should be loud about while the port is
/// still free - the trace directory, the ceiling, the listen address, the key
/// table - and the socket itself, which is one for the whole process.
/// `from_env_file` names the variables `.env` gave the process at start
/// (`secrets::load_into_environment`).
///
/// `control` is the settings page, bound before the config was loaded (one-process plan C2a): a
/// failure below that a save can fix is the `Err`, with the page, for [`run`] to hand to
/// [`ControlPlane::refuse`] (the page alone, or the exit serve always made); once they are all
/// passed the page serves beside the bots, and once the bots run it applies its saves through the
/// watch (C2b). A failure of the shared runtime (the trace directory, the store, the hub, a
/// listener) exits as before. `Ok` once serve has ended.
async fn serve_shard(
    mut set: Vec<bots::BotConfig>,
    max_requests: Option<u32>,
    from_env_file: std::collections::BTreeSet<String>,
    on_refusal: OnRefusal,
    mut control: ControlPlane,
) -> Result<(), Refusal> {
    if set.is_empty() {
        // `bots::load_bots` always yields at least the bot `local`; refused
        // rather than indexed into.
        return Err(Refusal::new(control, "no bot is configured"));
    }
    for bot in &set {
        // Serving is the many-bot shape even at one bot, so the wire
        // trace is per bot (plan H10): NS_TRACE names a directory and
        // each bot writes its own file in it. Refused here, at startup,
        // rather than on the first request.
        if let Err(e) = check_trace_dir(&bot.id) {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
    // The same swap the base config gets: NS_PROVIDER=ollama ns-app (one-process plan A4: one
    // function, so a reload can normalise the wanted set the same way).
    // Read once: the watch normalises every set it loads with the same values (B5).
    let (provider, model) = (env_override("NS_PROVIDER"), env_override("NS_MODEL"));
    nssettings::diff::normalise(&mut set, provider.clone(), model.clone());
    // Each bot's own key variables are read from `.env` as it is now, where the watch reads them
    // (`.env` is in the working directory, where `main` loaded it from): stamped here as the
    // watch stamps every set it loads, so a value changed later rebuilds that bot (page plan 3d).
    let own_keys: crate::env::Keys = {
        let from_env_file = from_env_file.clone();
        Arc::new(move |name: &str| {
            crate::admin::secrets::current(std::path::Path::new("."), &from_env_file, name)
        })
    };
    crate::env::stamp_own_keys(&mut set, &*own_keys);
    // The shared keys keep these values until a restart; one `.env` later gives differently is
    // said as needing one (3d, C2b). A bot's own key is not among them.
    let shared_keys = Arc::new(crate::env::SharedKeys::at_start(&set));
    // `[serve]` and the shard ceiling are read from the one `config.toml`
    // every bot parses, and a `[[bots]]` entry cannot set them, so any
    // member's copy is the process's.
    let process = &set[0];
    // Plan B6: the ceiling on turns running at once across every bot this
    // process runs - the shard's, not a bot's. Read before the bind, so
    // a typo is refused while the port is still free.
    let shard = match process.app.engine.shard_worker_slots() {
        Ok(slots) => nsengine::dispatch::ShardSlots::new(slots),
        Err(e) => return Err(Refusal::new(control, factory::StartupError::Config(e))),
    };
    let serve_cfg = &process.app.serve;
    // Shared auth off loopback is refused here rather than at the bind
    // (plan A6): the port is still free, and the message names the config
    // key instead of the socket.
    if let Err(e) = factory::check_serve_address(serve_cfg).await {
        return Err(Refusal::new(control, e));
    }
    // Which resolver the listener decides identity with is the whole of
    // `[serve] auth`, over every web bot: one key set, and a token's `bot`
    // claim names the bot it reaches; a `web = false` bot is not in the list. A missing
    // token, an unnamed signing key, or one shared token asked to stand for
    // several web bots is refused before the socket. Both listeners hold it
    // for the life of the process; its loopback rule is `[serve] auth`'s, fixed
    // here, whatever web bots it is later swapped to (one-process plan B3).
    let auth = match auth::ServeAuth::new(&set, &crate::env_value) {
        Ok(auth) => Arc::new(auth),
        Err(e) => return Err(Refusal::new(control, e)),
    };
    // One store for the whole process (S3): `[store]` is shared, so it is
    // opened once, before the bind, and every engine gets the same handle. The
    // webhook's inbox is in it too (WhatsApp plan D5), so it opens first.
    let sqlite = match crate::models::store(&process.app) {
        Ok(store) => Arc::new(store),
        Err(e) => e.exit(),
    };
    // What both listeners decide identity with: `auth`, wrapped so a verified web customer's
    // hello may name one of their conversations in the store's registry (conversations plan 3d,
    // K6b). Its loopback rule and words stay `auth`'s; B3's swaps still apply underneath.
    let conversations: Arc<dyn nscore::Conversations> = sqlite.clone();
    let resolver = auth::with_conversations(auth.clone(), conversations.clone());
    // The answered ids the old seen file remembers, once, before the webhook can take a message
    // (WhatsApp plan D7): a redelivery of one of them is then a retry and not a new message.
    match seed_from_seen_file(&sqlite, &process.app.http.seen_path).await {
        Ok(0) => {}
        Ok(seeded) => eprintln!(
            "ns-app serve: {seeded} answered message ids from {} are now in the store's inbox; \
             the file is no longer read and can be deleted",
            process.app.http.seen_path.trim()
        ),
        Err(e) => factory::StartupError::Serve(format!(
            "cannot seed the inbox from {}: {e}",
            process.app.http.seen_path.trim()
        ))
        .exit(),
    }
    let inbox: Arc<dyn nscore::Inbox> = sqlite.clone();
    // Every way in meets at one hub: a bot's queue is filled by its
    // sockets, its browser windows and its platform webhooks alike, and its
    // engine drains that one queue rather than one per transport. It is also
    // the shutdown — the last way in closed, not the first. It stores every
    // window, request and socket message in the store's inbox before it runs,
    // and each bot's session pump hands them over (one-process plan D5, 3f).
    let hub = nschannel_hub::Hub::with_inbox(inbox.clone());
    let bots: Vec<String> = set.iter().map(|b| b.id.clone()).collect();
    // The platforms this shard answers webhooks for, read while the ports are still free. A
    // number claimed twice stops the start; a WhatsApp account not finished yet only keeps its
    // webhook closed, said here, and everything else serves (S5 review).
    //
    // Its three keys are read through `secrets::current`, the way a reload reads them (WhatsApp
    // plan W2). `.env` is in the working directory, where `main` loaded it from.
    let lookup = |name: &str| {
        crate::admin::secrets::current(std::path::Path::new("."), &from_env_file, name)
    };
    let telegram_names = set.iter().filter_map(|b| b.telegram_token_env.clone());
    let fixed: Vec<String> = factory::whatsapp_key_names(&set, &process.app.http)
        .into_iter()
        .chain(telegram_names)
        .filter(|name| crate::admin::secrets::is_fixed(&from_env_file, name))
        .collect();
    if !fixed.is_empty() {
        let (verb, them) = match fixed.len() {
            1 => ("was", "it"),
            _ => ("were", "them"),
        };
        eprintln!(
            "ns-app serve: platform key {} {verb} exported before serve started and wins over \
             .env: a change to {them} in .env is not read by this process",
            fixed.join(", "),
        );
    }
    let (mut platforms, whatsapp_closed) =
        match factory::shard_platforms(&set, &process.app.http, inbox.clone(), &lookup) {
            Ok(platforms) => {
                if let Some(why) = &platforms.whatsapp_closed {
                    eprintln!(
                        "ns-app serve: WhatsApp is not answered yet: {why}. Every other way in \
                         serves; the webhook opens once the setup is finished in config.toml \
                         and .env."
                    );
                }
                let closed = platforms.whatsapp_closed.is_some();
                (platforms.endpoints, closed)
            }
            Err(e) => return Err(Refusal::new(control, e)),
        };
    // One WhatsApp endpoint for the process even while it is closed, so the watch below can
    // open it without a restart (WhatsApp plan W4, hazard 4c.1). Without `[http] listen` there is
    // nowhere to deliver to, and no watch.
    let whatsapp = if process.app.http.enabled() {
        let endpoint = match platforms
            .iter()
            .find(|e| e.name() == nschannel_http::whatsapp::CHANNEL)
        {
            Some(open) => open.clone(),
            None => {
                let closed = factory::whatsapp_endpoint(inbox.clone());
                platforms.push(closed.clone());
                closed
            }
        };
        // What the start set it to, so the watch logs only a real change: the call
        // `shard_platforms` made, over the same files.
        let at_start = match factory::whatsapp_wanted(&set, &process.app.http, &bots, &lookup) {
            Ok(wanted) => watch::State::of(&wanted),
            Err(e) => return Err(Refusal::new(control, factory::StartupError::from(e))),
        };
        Some((endpoint, at_start))
    } else {
        None
    };
    // One Telegram endpoint too, open when its bots are ready and closed otherwise, so the watch
    // can open it without a restart (Telegram plan T4). One token in two variables stops the
    // start; anything else not ready only keeps it closed, said here.
    let telegram = if process.app.http.enabled() {
        let wanted = match factory::telegram_wanted(&set, &process.app.http, &bots, &lookup) {
            Ok(wanted) => wanted,
            Err(e) => return Err(Refusal::new(control, factory::StartupError::from(e))),
        };
        let endpoint = factory::telegram_endpoint(inbox);
        if let factory::TelegramWanted::Open(open) = &wanted {
            endpoint.open_with(Arc::new(open.adapter()));
        }
        platforms.push(endpoint.clone());
        let at_start = watch::TelegramState::of(&wanted);
        for line in at_start.at_start() {
            eprintln!("{line}");
        }
        Some((endpoint, at_start, wanted))
    } else {
        if set.iter().any(|b| b.telegram_token_env.is_some()) {
            eprintln!("telegram: {}", factory::TelegramClosed::NoListen);
        }
        None
    };
    // The catalogue's keys, also while the ports are free, so a missing key
    // is refused by name instead of failing a build below. One `[datastore]`
    // serves every bot.
    if let Err(e) = factory::datastore_secrets()
        .and_then(|secrets| factory::check_datastore_keys(&process.app, &secrets))
    {
        return Err(Refusal::new(control, e));
    }
    // Every failure a save could fix is behind us: the page serves beside the bots from here,
    // or one line says why it cannot (one-process plan C2a). A save before the bots run is
    // answered "starting" (C2b).
    control.serve_beside();
    // Every bot's queue before either way in serves: an ingress refuses
    // a message for a bot with no queue, so a queue opened after the
    // bind would turn away whoever spoke first.
    // Each is handed to its bot's start below (one-process plan B4a).
    let mut opened = std::collections::HashMap::with_capacity(set.len());
    for bot in &set {
        let Some(channel) = open_channel(&hub, &bot.id) else {
            factory::StartupError::Serve(format!("the hub closed before {} could start", bot.id))
                .exit()
        };
        opened.insert(bot.id.clone(), channel);
    }
    // One socket serves the whole process, so the bind is the caller's and
    // not the factory's (plan A1): a shard building one engine per bot
    // would otherwise reach for the same address once per bot.
    let listener = match nschannel_tcp::TcpChannel::bind_on(
        hub.clone(),
        &serve_cfg.listen,
        resolver.clone(),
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
        match auth::bind_http(hub.clone(), cfg, resolver, platforms.clone(), conversations).await {
            Ok(http) => {
                eprintln!(
                    "http: chat windows, requests and platform webhooks on {}",
                    http.local_addr()
                );
                Some(http)
            }
            Err(e) => e.exit(),
        }
    } else {
        None
    };
    // Every bot now, as a reconcile from no bot to the loaded set (one-process plan B4a): each
    // through the path a later change takes, in 3b's order - its engine, its dispatcher, its
    // inbox rows put back to waiting, its pumps, the resolver. The listeners are already up, so
    // a message sent meanwhile waits in its bot's queue. A bot that does not build is refused
    // by name and the others serve when started from a terminal or with --keep-up; unattended
    // or with --strict it stops the start, as it always did (Q17).
    let mut runtimes = runtimes::Runtimes::new(runtimes::Shared {
        hub: hub.clone(),
        sqlite: sqlite.clone(),
        shard,
        addr,
        platforms: platforms.clone(),
        auth,
        keys: Arc::new(crate::env_value),
        own_keys,
        max_requests,
    });
    let reconciler = runtimes.reconciler();
    let started = match runtimes.start(&set, opened, on_refusal).await {
        Ok(started) => started,
        Err(e) => e.into_startup().exit(),
    };
    for (bot, e) in &started.refused {
        eprintln!(
            "ns-app serve: bot {bot} is refused and not served; every other bot serves \
             (started from a terminal, or --keep-up; --strict stops serve instead): {e}"
        );
    }
    // The webhook's pumps and the session pumps run once their bot's engine does: one per bot,
    // from the inbox to its queue. A message stored meanwhile waits in the inbox (WhatsApp plan
    // D5, one-process plan D5). The requeue covers every way in, so the line names the inbox.
    if started.requeued > 0 {
        eprintln!(
            "inbox: {} messages were taken but not finished before the last stop; they \
             wait again",
            started.requeued
        );
    }
    if whatsapp_closed {
        log_waiting(sqlite.as_ref(), &set).await;
    }
    // Telegram is told where to deliver only now, with the endpoint open and its pumps running,
    // so its first delivery is taken (Telegram plan T4).
    let telegram = telegram.map(|(endpoint, at_start, wanted)| watch::TelegramWatch {
        endpoint,
        at_start,
        webhooks: webhooks::Webhooks::start(
            Arc::new(nschannel_http::platform::ReqwestReplyTransport::new()),
            webhooks::RETRIES.to_vec(),
            webhooks::Wanted::of(&wanted),
        ),
    });
    // The bots that run, in the order they were loaded: a refused one is not among them.
    let running: Vec<String> = bots
        .into_iter()
        .filter(|id| !started.refused.iter().any(|(bot, _)| bot.as_str() == id))
        .collect();
    let ids = if running.is_empty() {
        "no bot".to_string()
    } else {
        running.join(", ")
    };
    let platforms = whatsapp.map(|(endpoint, at_start)| watch::Platforms {
        endpoint,
        at_start,
        telegram,
    });
    // What a save that fixed the start is told (C2b), and what the page reads from here on.
    let started_applied = control::started_applied(&set, &started);
    let live = reconciler.clone();
    let bots_watch = watch::BotsWatch {
        reconciler,
        refused_at_start: started
            .refused
            .iter()
            .map(|(bot, e)| (bot.clone(), e.to_string()))
            .collect(),
        started: set,
        provider,
        model,
        passes: Arc::default(),
        shared_keys,
    };
    let passes = watch_files(platforms, bots_watch, from_env_file, running);
    // The page's conversations and customers from here on (page plan 3j).
    control.show_store(sqlite.clone(), hub.clone());
    control.serving(live, passes, started_applied);
    println!(
        "serving {ids} on {addr} — one session per connection, facts kept per customer and shared by the bots  ·  \
         `ns-app providers` lists the backends",
    );
    // The one task in the set (M1): it owns every dispatcher.
    let mut runs = tokio::task::JoinSet::new();
    runs.spawn(runtimes.run());
    let outcome = run_all(runs).await;
    // Held until every dispatcher is done: each is a way in, and dropping the
    // last of them is what shuts the hub down.
    drop(listener);
    drop(http);
    if let Err(stop) = outcome {
        eprintln!("engine stopped: {stop}");
        std::process::exit(stop.code());
    }
    Ok(())
}

/// This bot's queue in the hub, made at startup, and the channel its
/// engine drains it through. `None` once the hub is closed or when the
/// bot's queue was already opened.
fn open_channel(hub: &nschannel_hub::Hub, bot: &str) -> Option<Arc<dyn nscore::Channel>> {
    let channel = hub.open(bot)?;
    Some(channel as Arc<dyn nscore::Channel>)
}

/// Watches the working directory, where `main` read `config.toml` and `.env` from, with `bots/`
/// and the library folders in it, and applies what they want of the bots (one-process plan B5)
/// and of the WhatsApp and Telegram webhooks (WhatsApp plan W4, Telegram plan T4) while serve
/// runs. A watch that cannot start is one line, and then a change needs a restart; Telegram is
/// still told at start. Where the settings page asks for a pass after a save (C2b), when the
/// watch runs.
fn watch_files(
    platforms: Option<watch::Platforms>,
    bots: watch::BotsWatch,
    from_env_file: std::collections::BTreeSet<String>,
    running: Vec<String>,
) -> Option<watch::Passes> {
    let dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let shown = dir.display().to_string();
    let files = watch::Files {
        dir,
        from_env_file,
        running,
    };
    let say: watch::Say = Arc::new(|line| eprintln!("{line}"));
    match watch::watch(files, platforms, Some(bots), say) {
        Ok(passes) => {
            eprintln!(
                "ns-app serve: watching {shown}: a change to config.toml, .env, bots/ or the \
                 library is applied without a restart, one bot at a time; a changed shared \
                 section is named as needing one"
            );
            Some(passes)
        }
        Err(e) => {
            eprintln!(
                "ns-app serve: cannot watch {shown} ({e}): a change to config.toml, .env, bots/ \
                 or the library needs a restart"
            );
            None
        }
    }
}

/// The platform whose messages the old seen file and the waiting count are about: the only one.
const WHATSAPP: &str = "whatsapp";

/// Seeds the inbox from `[http] seen_path`, the file of answered message ids the inbox replaced:
/// its ids become done rows, so a redelivery of one is not run again. Only when the file exists
/// and the inbox is empty (the store checks); after that the inbox knows more than the file.
/// How many ids were stored.
async fn seed_from_seen_file(
    sqlite: &nsmemory_sqlite::SqliteStore,
    seen_path: &str,
) -> Result<usize, nscore::StoreError> {
    let path = seen_path.trim();
    if path.is_empty() || !std::path::Path::new(path).is_file() {
        return Ok(0);
    }
    let ids = nschannel_http::SeenIds::open(path).ids();
    sqlite
        .seed_inbox(WHATSAPP, &ids, nscore::Timestamp(nscore::now_ms()))
        .await
}

/// Starts these bots' webhook pumps and session pumps, once their engines run. First the messages
/// the last run took but did not finish wait again (the inbox's `queued` rows, of every way in:
/// their pump stopped with the process), so the pumps pick them up; then one pump per bot per
/// platform, and one session pump per bot on a hub with an inbox (one-process plan D5). Only
/// these bots' rows: another bot's row in flight is left alone (one-process plan M2). How many
/// waited again.
async fn start_pumps(
    sqlite: &nsmemory_sqlite::SqliteStore,
    platforms: &[Arc<nschannel_http::PlatformEndpoint>],
    hub: &Arc<nschannel_hub::Hub>,
    bots: &[String],
) -> Result<usize, nscore::StoreError> {
    let mut taken = 0;
    for bot in bots {
        taken += sqlite.requeue_inbox_for(bot).await?;
    }
    for endpoint in platforms {
        endpoint.start(hub.clone(), bots.to_vec());
    }
    for bot in bots {
        // False on a hub with no inbox (the terminal's, some tests'): nothing to pump.
        hub.start_session_pump(bot);
    }
    Ok(taken)
}

/// With the WhatsApp webhook closed nothing answers what its inbox holds, so serve says how much
/// waits there. Counted up to [`COUNTED`] per bot: past that the number is a backlog either way.
async fn log_waiting(inbox: &dyn nscore::Inbox, set: &[bots::BotConfig]) {
    const COUNTED: usize = 10_000;
    let mut waiting = 0;
    let mut at_least = false;
    for bot in set.iter().filter(|b| !b.whatsapp_numbers.is_empty()) {
        match inbox.waiting(WHATSAPP, &bot.id, None, COUNTED).await {
            Ok(rows) => {
                at_least |= rows.len() >= COUNTED;
                waiting += rows.len();
            }
            Err(e) => {
                eprintln!("whatsapp: cannot count the messages waiting in the inbox: {e}");
                return;
            }
        }
    }
    if waiting > 0 {
        let more = if at_least { "at least " } else { "" };
        eprintln!(
            "whatsapp: {more}{waiting} messages wait in the inbox; they are answered once the \
             webhook opens"
        );
    }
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
    /// use up `[serve] max_connections` for every bot.
    Engine { bot: String, error: EngineError },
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
            Self::Engine { bot, error } => write!(f, "{bot}: {error}"),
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
            Ok((bot, Err(error))) => return Err(RunStop::Engine { bot, error }),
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

mod auth;
mod control;
pub(crate) use control::ControlPlane;
#[cfg(test)]
mod restart;
mod runtimes;
pub(crate) use runtimes::{on_refusal, take_start_flag, OnRefusal};

mod watch;
mod webhooks;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clients::trace_path;
    use crate::DEFAULT_BOT;

    /// Chat-elements plan, CE-3, on the serve path: through the channel
    /// `serve` opens for a bot, with the real hub behind it, a reply
    /// reaches the window whole: its elements and the bot's labels, not
    /// the text fallback.
    #[tokio::test]
    async fn a_bot_s_reply_reaches_the_window_with_its_elements() {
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

    /// S3: the terminal runs the first bot by default, the one `--bot`
    /// names otherwise, and refuses an id that is not configured, listing
    /// the ids that are.
    #[test]
    fn pick_bot_defaults_to_the_first_and_refuses_an_unknown_id() {
        let root = tempfile::tempdir().expect("tempdir");
        let text = "[[bots]]\nid = \"sales\"\n[[bots]]\nid = \"returns\"\n";
        let set = || bots::load_bots(text, root.path()).expect("two bots");
        assert_eq!(pick_bot(set(), None).expect("the first").id, "sales");
        assert_eq!(
            pick_bot(set(), Some("returns")).expect("the named one").id,
            "returns"
        );
        let err = match pick_bot(set(), Some("support")) {
            Err(e) => e.to_string(),
            Ok(t) => panic!("an unknown bot was picked: {}", t.id),
        };
        assert!(err.contains("support"), "{err}");
        assert!(err.contains("sales") && err.contains("returns"), "{err}");
    }

    /// R2. The trace file is named for the bot that was resolved, not for
    /// the id the process would have used had there been no `[[bots]]`: a
    /// single bot `acme` writes `acme.jsonl`. Labelling it before the set
    /// was loaded put acme's prompts in `local.jsonl`.
    #[test]
    fn a_bot_s_trace_is_named_for_the_bot_not_the_default() {
        let root = tempfile::tempdir().expect("tempdir");
        let set = bots::load_bots("[[bots]]\nid = \"acme\"\n", root.path()).expect("one overlay");
        let bot = pick_bot(set, None).expect("one bot");
        assert_ne!(bot.id, DEFAULT_BOT, "the overlay names it");

        let dir = root.path().join("trace");
        let named = trace_path(&dir.to_string_lossy(), Some(&bot.id)).expect("a trace path");
        assert!(named.ends_with("acme.jsonl"), "{named}");
        let defaulted =
            trace_path(&dir.to_string_lossy(), Some(DEFAULT_BOT)).expect("a trace path");
        assert_ne!(named, defaulted, "the default id is a different file");
    }
}
