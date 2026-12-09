//! One-process plan B4a: serve's start through "added", and the reconcile task as what keeps
//! serve up (M1, Q17). The bots are refused by a learned-rules file that does not parse, the
//! first thing a build reads, so no test here reaches a model.

use super::super::{run_all, RunStop};
use super::*;
use crate::config::AuthMode;
use nschannel_http::platform::MockReplyTransport;
use nsidentity::{Hello, IdentityResolver};
use std::time::Duration;

const KEY: &str = "NS_TEST_B4A_KEY";
/// How long a test waits for something that should happen.
const T: Duration = Duration::from_secs(10);
/// How long a test waits for something that must not happen.
const QUIET: Duration = Duration::from_millis(300);

/// Keys from this table only: no test here reads or writes the process environment.
fn keys(name: &str) -> Option<String> {
    (name == KEY).then(|| "the b4a signing key".to_string())
}

/// `ids` as configured web bots under JWT auth, every one refused at its build: its learned
/// rules file does not parse.
fn refused_bots(root: &std::path::Path, ids: &[&str]) -> Vec<BotConfig> {
    let broken = root.join("learned.broken.toml");
    std::fs::write(&broken, "this is = = not toml").expect("the broken rules file");
    let mut base = format!(
        "[llm]\nprovider = \"ollama\"\n\
         [serve]\nlisten = \"127.0.0.1:7391\"\n\
         [store]\npath = {:?}\n",
        root.join("ns.sqlite").display().to_string(),
    );
    for id in ids {
        base.push_str(&format!("[[bots]]\nid = {id:?}\n"));
    }
    let mut set = crate::bots::load_bots(&base, root).expect("the fixture bots");
    for bot in &mut set {
        bot.app.serve.auth = AuthMode::Jwt;
        bot.app.auth.signing_key_envs = vec![KEY.into()];
        bot.app.evolution.learned_path = broken.display().to_string();
    }
    set
}

fn jwt(bot: &str) -> Hello {
    Hello {
        token: nsidentity::mint_hs256(
            b"the b4a signing key",
            bot,
            "u1",
            nsidentity::now_secs(),
            600,
        )
        .expect("a token"),
        session: None,
        conversation: None,
    }
}

/// What a test holds of the parts it hands the runtimes.
struct Parts {
    hub: Arc<Hub>,
    /// The one way in: dropping it shuts the hub down.
    ingress: nschannel_hub::Ingress,
    auth: Arc<ServeAuth>,
    whatsapp: Arc<PlatformEndpoint>,
}

/// Runtimes over a fresh store in `root`, with a resolver made over `set` as serve makes it, and
/// `set`'s queues opened, as serve opens them before the bind.
fn runtimes(
    root: &std::path::Path,
    set: &[BotConfig],
) -> (Runtimes, HashMap<String, Arc<dyn Channel>>, Parts) {
    let sqlite = Arc::new(SqliteStore::open(&root.join("ns.sqlite")).expect("the store"));
    let hub = Hub::new();
    let ingress = hub.ingress();
    let auth = Arc::new(ServeAuth::new(set, &keys).expect("the resolver"));
    let whatsapp = PlatformEndpoint::new(
        nschannel_http::whatsapp::CHANNEL,
        MockReplyTransport::new(vec![]),
        sqlite.clone(),
    );
    let opened = set
        .iter()
        .map(|bot| {
            let channel = super::super::open_channel(&hub, &bot.id).expect("an open hub");
            (bot.id.clone(), channel)
        })
        .collect();
    let runtimes = Runtimes::new(Shared {
        hub: hub.clone(),
        sqlite,
        shard: ShardSlots::new(4),
        addr: "127.0.0.1:9".parse().expect("a literal address"),
        platforms: vec![whatsapp.clone()],
        auth: auth.clone(),
        keys: Arc::new(keys),
        own_keys: Arc::new(keys),
        max_requests: None,
    });
    let parts = Parts {
        hub,
        ingress,
        auth,
        whatsapp,
    };
    (runtimes, opened, parts)
}

/// `run_all` over the reconcile task alone, as serve runs it.
fn serve(runtimes: Runtimes) -> tokio::task::JoinHandle<Result<(), RunStop>> {
    let mut runs = JoinSet::new();
    runs.spawn(runtimes.run());
    tokio::spawn(run_all(runs))
}

/// Q17, from a terminal or with --keep-up: every bot refused at start, serve still runs (M1),
/// until the hub shuts down, and then it ends cleanly.
#[tokio::test]
async fn with_every_bot_refused_serve_keeps_running_until_the_hub_shuts_down() {
    let root = tempfile::tempdir().expect("tempdir");
    let set = refused_bots(root.path(), &["sales", "returns"]);
    let (mut runtimes, opened, parts) = runtimes(root.path(), &set);

    let started = runtimes
        .start(&set, opened, OnRefusal::KeepUp)
        .await
        .expect("kept up");
    let refused: Vec<&str> = started.refused.iter().map(|(b, _)| b.as_str()).collect();
    assert_eq!(refused, ["sales", "returns"], "each refused, by name");

    let serving = serve(runtimes);
    tokio::time::sleep(QUIET).await;
    assert!(!serving.is_finished(), "serve runs with no bot");

    drop(parts.ingress);
    let outcome = tokio::time::timeout(T, serving)
        .await
        .expect("serve ends once the hub shuts down")
        .expect("the serve task");
    assert!(outcome.is_ok(), "a shutdown is a clean end");
}

/// Q17, unattended or with --strict: a bot that does not build stops the start with its build
/// error, as serve always did.
#[tokio::test]
async fn unattended_a_refused_bot_stops_the_start_with_its_build_error() {
    let root = tempfile::tempdir().expect("tempdir");
    let set = refused_bots(root.path(), &["sales"]);
    let (mut runtimes, opened, _parts) = runtimes(root.path(), &set);

    let refused = match runtimes.start(&set, opened, OnRefusal::Exit).await {
        Err(e) => e,
        Ok(_) => panic!("an unattended start must stop on a refused bot"),
    };
    assert!(refused.refuses_one_bot(), "{refused}");
    let stop = refused.into_startup();
    assert!(matches!(stop, StartupError::Rules { .. }), "{stop}");
    assert!(stop.to_string().contains("learned.broken.toml"), "{stop}");
    assert_eq!(stop.code(), 1);
}

/// M1: a dispatcher that fails still stops serve with its status (3 for a cap), through the
/// reconcile task and `run_all` as they are.
#[tokio::test]
async fn a_dispatcher_that_fails_stops_serve_with_its_status() {
    let root = tempfile::tempdir().expect("tempdir");
    let set = refused_bots(root.path(), &["sales"]);
    let (mut runtimes, _opened, _parts) = runtimes(root.path(), &set);
    runtimes.spawn_dispatcher(BotId::new("idle"), std::future::pending());
    runtimes.spawn_dispatcher(BotId::new("metered"), async {
        Err(EngineError::RequestCap { spent: 1, cap: 1 })
    });

    let stop = match tokio::time::timeout(T, serve(runtimes))
        .await
        .expect("serve stops once a dispatcher fails")
        .expect("the serve task")
    {
        Err(stop) => stop,
        Ok(()) => panic!("a failed dispatcher must stop serve"),
    };
    assert!(stop.to_string().starts_with("metered:"), "{stop}");
    assert_eq!(stop.code(), 3, "the terminal's status for a cap");
}

/// M1: a dispatcher that ends cleanly while the hub is open (a planned stop) ends nothing.
#[tokio::test]
async fn a_dispatcher_that_ends_cleanly_ends_nothing() {
    let root = tempfile::tempdir().expect("tempdir");
    let set = refused_bots(root.path(), &["sales"]);
    let (mut runtimes, _opened, parts) = runtimes(root.path(), &set);
    runtimes.spawn_dispatcher(BotId::new("stopped"), async { Ok(()) });

    let serving = serve(runtimes);
    tokio::time::sleep(QUIET).await;
    assert!(!serving.is_finished(), "serve runs on");

    parts.hub.shutdown();
    let outcome = tokio::time::timeout(T, serving)
        .await
        .expect("serve ends once the hub shuts down")
        .expect("the serve task");
    assert!(outcome.is_ok());
}

/// A refused bot leaves nothing behind: no queue (a message for it is refused as for a bot
/// never configured), no pump, and no resolver entry.
#[tokio::test]
async fn a_refused_bot_leaves_no_queue_pump_or_resolver_entry() {
    let root = tempfile::tempdir().expect("tempdir");
    let set = refused_bots(root.path(), &["sales"]);
    let (mut runtimes, opened, parts) = runtimes(root.path(), &set);
    assert!(
        parts.hub.sender_for("sales").is_some(),
        "opened before the bind"
    );
    parts
        .auth
        .resolve(jwt("sales"))
        .await
        .expect("its token is taken before the start");

    runtimes
        .start(&set, opened, OnRefusal::KeepUp)
        .await
        .expect("kept up");

    assert!(parts.hub.sender_for("sales").is_none(), "its queue is gone");
    assert!(
        parts.hub.sender_for("never").is_none(),
        "as for an unknown bot"
    );
    assert!(!parts.whatsapp.stop("sales"), "no pump was started");
    assert!(
        parts.auth.resolve(jwt("sales")).await.is_err(),
        "its token is refused"
    );
}

/// Q4's rule for a bot refused at start (Q17): a flag decides; without one, a terminal keeps
/// the others up and an unattended start exits.
#[test]
fn the_terminal_and_the_flags_decide_what_a_refused_bot_does() {
    let table = [
        (true, None, OnRefusal::KeepUp),
        (false, None, OnRefusal::Exit),
        (true, Some(StartFlag::KeepUp), OnRefusal::KeepUp),
        (false, Some(StartFlag::KeepUp), OnRefusal::KeepUp),
        (true, Some(StartFlag::Strict), OnRefusal::Exit),
        (false, Some(StartFlag::Strict), OnRefusal::Exit),
    ];
    for (terminal, flag, wanted) in table {
        assert_eq!(on_refusal(terminal, flag), wanted, "{terminal} {flag:?}");
    }
}

/// `--keep-up` and `--strict` come out of serve's arguments and leave the rest in order; both
/// at once are refused.
#[test]
fn serve_s_start_flags_are_taken_out_of_its_arguments() {
    let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(
        take_start_flag(args(&["--max-requests", "5", "--keep-up"])),
        Ok((Some(StartFlag::KeepUp), args(&["--max-requests", "5"])))
    );
    assert_eq!(
        take_start_flag(args(&["--strict"])),
        Ok((Some(StartFlag::Strict), Vec::new()))
    );
    assert_eq!(take_start_flag(Vec::new()), Ok((None, Vec::new())));
    assert_eq!(
        take_start_flag(args(&["--keep-up", "--strict"])),
        Err(StartFlagError::Both)
    );
}

mod changes;
