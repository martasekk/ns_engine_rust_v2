//! One-process plan C2b (3d; review S1): a save through the settings page under serve is applied
//! by the watch's own pass and its answer says what came of it; a key the page saves goes to
//! `.env` only; the page's live view says what runs. Over B5's folder and B4b's seam
//! ([`Runtimes::with_build`]), with the real page on a loopback port, called over HTTP.

use super::*;
use crate::serve::control::{exported, ServeHooks};
use crate::serve::runtimes::Reconciler;
use nsadmin::ControlHooks;
use std::collections::BTreeSet;

/// A persona text the builder refuses, as a build that fails would be.
const REFUSE: &str = "REFUSE";

/// B5's recording builder, except that a persona containing [`REFUSE`] is recorded and refused.
fn refusing(store: Arc<SqliteStore>, built: Arc<Mutex<Vec<(String, String)>>>) -> Build {
    let recording = recording(store, built.clone());
    Arc::new(
        move |bot: BotConfig, channel: Arc<dyn Channel>| -> Building {
            if !bot.app.persona.text.contains(REFUSE) {
                return recording(bot, channel);
            }
            built
                .lock()
                .expect("the build list")
                .push((bot.id.clone(), bot.app.persona.text.clone()));
            let refused = format!("{}: this persona does not build", bot.id);
            Box::pin(async move { Err(factory::StartupError::Config(refused)) })
        },
    )
}

/// Serve's bots over one folder with the watch running, and the settings page in front of them
/// with serve's hooks.
struct Served {
    root: tempfile::TempDir,
    _hub: Arc<Hub>,
    _ingress: nschannel_hub::Ingress,
    built: Arc<Mutex<Vec<(String, String)>>>,
    passes: Arc<AtomicUsize>,
    /// The page's address and its token.
    page: std::net::SocketAddr,
    token: String,
    /// The names `.env` gave the process at start: none here.
    from_env_file: BTreeSet<String>,
}

impl Served {
    /// The folder holds `config_text`; serve starts its bots (a refused one is kept out, as from
    /// a terminal), the watch's first pass has ended, and the page serves.
    async fn start(config_text: &str) -> Served {
        let root = tempfile::tempdir().expect("tempdir");
        std::fs::write(root.path().join(CONFIG_FILE), config_text).expect("config.toml");
        let mut set = crate::bots::load_bots(config_text, root.path()).expect("the bots load");
        normalise(&mut set, None, None);

        let sqlite = Arc::new(SqliteStore::open(&root.path().join("ns.sqlite")).expect("store"));
        let hub = Hub::new();
        let ingress = hub.ingress();
        let opened = set
            .iter()
            .map(|bot| {
                let channel =
                    super::super::super::super::open_channel(&hub, &bot.id).expect("an open hub");
                (bot.id.clone(), channel)
            })
            .collect();
        let built = Arc::new(Mutex::new(Vec::new()));
        let shared = Shared {
            hub: hub.clone(),
            sqlite: sqlite.clone(),
            shard: ShardSlots::new(8),
            addr: "127.0.0.1:9".parse().expect("a literal address"),
            platforms: Vec::new(),
            auth: Arc::new(ServeAuth::new(&set, &keys).expect("the resolver")),
            keys: Arc::new(keys),
            own_keys: Arc::new(keys),
            max_requests: None,
        };
        let mut runtimes = Runtimes::with_build(shared, refusing(sqlite, built.clone()));
        let reconciler: Reconciler = runtimes.reconciler();
        let started = runtimes
            .start(&set, opened, OnRefusal::KeepUp)
            .await
            .expect("the start");
        let mut runs = JoinSet::new();
        runs.spawn(runtimes.run());
        tokio::spawn(super::super::super::super::run_all(runs));

        let passes = Arc::new(AtomicUsize::new(0));
        let bots = BotsWatch {
            reconciler: reconciler.clone(),
            started: set.clone(),
            provider: None,
            model: None,
            refused_at_start: started
                .refused
                .iter()
                .map(|(bot, e)| (bot.clone(), e.to_string()))
                .collect(),
            passes: passes.clone(),
            shared_keys: Arc::default(),
        };
        let asks = watch(
            Files {
                dir: root.path().to_path_buf(),
                from_env_file: BTreeSet::new(),
                running: set.iter().map(|bot| bot.id.clone()).collect(),
            },
            None,
            Some(bots),
            Arc::new(|line: &str| eprintln!("{line}")),
        )
        .expect("the watch starts");
        let (hooks, _fixes) = ServeHooks::new();
        hooks.serve(reconciler, Some(asks));
        let hooks: Arc<dyn ControlHooks> = hooks;

        let bound = crate::admin::bind("127.0.0.1:0", root.path(), &BTreeSet::new())
            .await
            .expect("the page binds");
        let (page, token) = (bound.local_addr(), bound.token().to_string());
        let is_set = exported(Arc::new(Mutex::new(BTreeSet::new())));
        tokio::spawn(crate::admin::serve(
            bound,
            root.path().to_path_buf(),
            is_set,
            hooks,
        ));
        let served = Served {
            root,
            _hub: hub,
            _ingress: ingress,
            built,
            passes,
            page,
            token,
            from_env_file: BTreeSet::new(),
        };
        until("the watch's first pass", || served.passes() > 0).await;
        served
    }

    fn passes(&self) -> usize {
        self.passes.load(Ordering::SeqCst)
    }

    /// The personas `bot` was built with, in order: refused builds too.
    fn builds(&self, bot: &str) -> Vec<String> {
        self.built
            .lock()
            .expect("the build list")
            .iter()
            .filter(|(id, _)| id == bot)
            .map(|(_, persona)| persona.clone())
            .collect()
    }

    /// One call to the page, with its token: the status and the JSON answer.
    async fn call(&self, method: &str, path: &str, body: &str) -> (u16, serde_json::Value) {
        let mut stream = tokio::net::TcpStream::connect(self.page)
            .await
            .expect("the page answers");
        let request = format!(
            "{method} {path} HTTP/1.1\r\nhost: page\r\nauthorization: Bearer {}\r\n\
             content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            self.token,
            body.len()
        );
        stream
            .write_all(request.as_bytes())
            .await
            .expect("the request");
        let mut answer = Vec::new();
        tokio::time::timeout(T, stream.read_to_end(&mut answer))
            .await
            .expect("an answer in time")
            .expect("the answer");
        let answer = String::from_utf8(answer).expect("UTF-8");
        let (head, body) = answer.split_once("\r\n\r\n").expect("a head and a body");
        let status = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .expect("a status");
        let json = serde_json::from_str(body).unwrap_or_else(|_| panic!("JSON: {body}"));
        (status, json)
    }

    /// A save of `values` into `bot`'s entry, or into config.toml's own tables.
    async fn save(&self, bot: Option<&str>, values: serde_json::Value) -> serde_json::Value {
        let body = match bot {
            Some(bot) => serde_json::json!({ "bot": bot, "values": values }),
            None => serde_json::json!({ "values": values }),
        };
        let (status, answer) = self.call("POST", "/api/settings", &body.to_string()).await;
        assert_eq!(status, 200, "{answer}");
        answer
    }
}

/// Two web bots, each with its own persona.
fn two_bots() -> String {
    config(
        LISTEN,
        "",
        "[[bots]]\nid = \"acme\"\npersona_text = \"Acme's voice.\"\n\
         [[bots]]\nid = \"globex\"\npersona_text = \"Globex's voice.\"\n",
    )
}

/// What the answer says of `bot`: its `"outcome"` and its `"error"`.
fn outcome_of(answer: &serde_json::Value, bot: &str) -> (String, Option<String>) {
    let row = answer["applied"]["bots"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["bot"] == bot))
        .unwrap_or_else(|| panic!("no row for {bot}: {answer}"));
    (
        row["outcome"].as_str().unwrap_or_default().to_string(),
        row["error"].as_str().map(str::to_string),
    )
}

/// A persona changed through the page's save route is applied before the save answers: that bot
/// is rebuilt with it and the answer says so; the other is unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persona_saved_through_the_page_rebuilds_that_bot_and_says_applied() {
    let s = Served::start(&two_bots()).await;
    let answer = s
        .save(
            Some("acme"),
            serde_json::json!({ "persona_text": "Acme's new voice." }),
        )
        .await;
    assert_eq!(answer["applied"]["kind"], "serve", "{answer}");
    assert_eq!(outcome_of(&answer, "acme").0, "applied", "{answer}");
    assert_eq!(outcome_of(&answer, "globex").0, "unchanged", "{answer}");
    let acme = s.builds("acme");
    assert_eq!(acme.len(), 2, "{acme:?}");
    assert!(acme[1].contains("Acme's new voice."), "{acme:?}");
    assert_eq!(s.builds("globex").len(), 1);
}

/// A save is applied once: the watch also sees the save's own write, and the pass that wakes
/// finds the set the save applied and builds nothing. A refused change shows it, since one tried
/// again would build again; the save's answer carries the refusal and its error. The write is
/// often seen before the save asks, and then one pass serves both; seen late, it is the pass
/// below, made certain by writing the same file again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_is_applied_once_though_the_watch_sees_its_write() {
    let s = Served::start(&two_bots()).await;
    let answer = s
        .save(
            Some("acme"),
            serde_json::json!({ "persona_text": format!("{REFUSE} this voice.") }),
        )
        .await;
    let (outcome, error) = outcome_of(&answer, "acme");
    assert_eq!(outcome, "refused", "{answer}");
    assert!(
        error.is_some_and(|e| e.contains("this persona does not build")),
        "{answer}"
    );
    // Well past the watch's settling time: its pass for the write has come and gone.
    tokio::time::sleep(QUIET).await;
    let before = s.passes();
    let path = s.root.path().join(CONFIG_FILE);
    let saved = std::fs::read_to_string(&path).expect("config.toml");
    std::fs::write(&path, saved).expect("the same file again");
    until("the watch's pass for the write", || s.passes() > before).await;
    assert_eq!(
        s.builds("acme").len(),
        2,
        "the start and the save's one build"
    );
}

/// A save that changes a shared section is answered with that section needing a restart, and
/// rebuilds no bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_section_saved_through_the_page_needs_a_restart_and_rebuilds_nothing() {
    let s = Served::start(&two_bots()).await;
    let answer = s
        .save(
            None,
            serde_json::json!({ "serve.listen": "127.0.0.1:7395" }),
        )
        .await;
    assert_eq!(
        answer["applied"]["needs_restart"],
        serde_json::json!(["[serve]"]),
        "{answer}"
    );
    for bot in ["acme", "globex"] {
        assert_eq!(outcome_of(&answer, bot).0, "unchanged", "{answer}");
    }
    tokio::time::sleep(QUIET).await;
    assert_eq!(s.builds("acme").len(), 1, "acme is not rebuilt");
    assert_eq!(s.builds("globex").len(), 1, "globex is not rebuilt");
}

/// S1: under serve a key saved through the page goes to `.env` only, never into the process, so
/// once `.env` is edited by hand the process reads the edit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_key_saved_through_the_page_then_edited_in_env_reads_as_the_edit() {
    let name = "NS_TEST_C2B_S1_KEY";
    let s = Served::start(&two_bots()).await;
    let body = serde_json::json!({ "name": name, "value": "from the page" }).to_string();
    let (status, answer) = s.call("POST", "/api/secret", &body).await;
    assert_eq!(status, 200, "{answer}");
    assert!(
        !crate::env::is_set(name),
        "the page under serve does not set the variable in the process"
    );
    std::fs::write(
        s.root.path().join(SECRETS_FILE),
        format!("{name}=\"edited by hand\"\n"),
    )
    .expect(".env");
    assert_eq!(
        secrets::current(s.root.path(), &s.from_env_file, name).as_deref(),
        Some("edited by hand")
    );
}

/// The page's live view names a bot refused at start, with its error, and the others running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_reports_a_refused_bot_with_its_error() {
    let s = Served::start(&config(
        LISTEN,
        "",
        &format!(
            "[[bots]]\nid = \"acme\"\npersona_text = \"Acme's voice.\"\n\
             [[bots]]\nid = \"globex\"\npersona_text = \"{REFUSE} Globex.\"\n"
        ),
    ))
    .await;
    let (status, live) = s.call("GET", "/api/live", "").await;
    assert_eq!(status, 200, "{live}");
    assert_eq!(live["kind"], "serving", "{live}");
    let row = |bot: &str| {
        live["bots"]
            .as_array()
            .and_then(|rows| rows.iter().find(|row| row["bot"] == bot).cloned())
            .unwrap_or_else(|| panic!("no row for {bot}: {live}"))
    };
    assert_eq!(row("acme")["state"], "running", "{live}");
    let globex = row("globex");
    assert_eq!(globex["state"], "refused", "{live}");
    assert_eq!(globex["serving"], false, "{live}");
    assert!(
        globex["error"]
            .as_str()
            .is_some_and(|e| e.contains("this persona does not build")),
        "{live}"
    );
}
