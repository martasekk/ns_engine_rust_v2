//! One-process plan B5: the watch applies what the files want of the bots. Over a temp folder
//! with `config.toml`, `bots/` and the library, serve's runtimes built through B4b's seam
//! ([`Runtimes::with_build`]) with a scripted engine that records each build, and the watch's
//! lines collected. Each waits for a change with a deadline; only "nothing happens" waits a fixed
//! [`QUIET`].

use super::super::super::auth::ServeAuth;
use super::super::super::runtimes::{Build, Building, OnRefusal, Runtimes, Shared};
use super::*;
use crate::factory::{self, BuiltBot};
use nschannel_hub::Hub;
use nscore::Channel;
use nsengine::dispatch::ShardSlots;
use nsmemory_sqlite::SqliteStore;
use tokio::task::JoinSet;
use tokio::time::Instant;

const KEY: &str = "NS_TEST_B5_KEY";
/// How long a test waits for something that must not happen: well past [`SETTLE`].
const QUIET: Duration = Duration::from_millis(1200);

/// Keys from this table only: no test here reads or writes the process environment.
fn keys(name: &str) -> Option<String> {
    (name == KEY).then(|| "the b5 signing key".to_string())
}

/// A `config.toml` for web bots under JWT auth: `[serve] listen`, any other sections, then the
/// `[[bots]]` entries.
fn config(listen: &str, sections: &str, bots: &str) -> String {
    format!(
        "[llm]\nprovider = \"ollama\"\n\
         [serve]\nlisten = {listen:?}\nauth = \"jwt\"\n\
         [auth]\nsigning_key_envs = [\"{KEY}\"]\n\
         {sections}{bots}"
    )
}

const LISTEN: &str = "127.0.0.1:7394";

/// A flow file named `id`, with `description` to tell two edits apart.
fn flow(id: &str, description: &str) -> String {
    serde_json::json!({
        "id": id, "version": 1, "roles": {}, "required_roles": [], "actions": [],
        "fast_path": [], "reply_template": null, "description": description,
    })
    .to_string()
}

/// The builder: a scripted engine for every bot, and `(bot, persona)` of each build.
fn recording(store: Arc<SqliteStore>, built: Arc<Mutex<Vec<(String, String)>>>) -> Build {
    Arc::new(
        move |bot: BotConfig, channel: Arc<dyn Channel>| -> Building {
            let store = store.clone();
            let built = built.clone();
            Box::pin(async move {
                built
                    .lock()
                    .expect("the build list")
                    .push((bot.id.clone(), bot.app.persona.text.clone()));
                let mut b = nscore::HarnessBuilder::new();
                b.set_emitter(Box::new(nsengine::script::ScriptedEmitter::answering(
                    Vec::new(),
                )));
                b.set_memory(store);
                b.set_shared_channel(channel.clone());
                b.set_consolidator(Box::new(nsengine::store::NoopConsolidator));
                b.add_tool(Arc::new(nsengine::script::EchoTool::new()));
                let engine = nsengine::turn::Engine::new(
                    b.build().expect("the parts build"),
                    nsengine::turn::EngineConfig::default(),
                );
                Ok::<_, factory::StartupError>(BuiltBot {
                    engine: Arc::new(engine),
                    channel,
                    worker_slots: 2,
                })
            })
        },
    )
}

/// Serve's bots over one folder, with the watch running.
struct Watched {
    root: tempfile::TempDir,
    hub: Arc<Hub>,
    /// The one way in: dropping it shuts the hub down.
    _ingress: nschannel_hub::Ingress,
    /// The set serve started with.
    started: Vec<BotConfig>,
    built: Arc<Mutex<Vec<(String, String)>>>,
    said: Arc<Mutex<Vec<String>>>,
    passes: Arc<AtomicUsize>,
}

impl Watched {
    /// The folder holds `config_text` and `files` (`(path, text)`, relative); serve starts every
    /// bot in it and the watch's first pass has ended.
    async fn start(config_text: &str, files: &[(&str, &str)]) -> Watched {
        Self::start_with_env(config_text, files, None).await
    }

    /// As [`start`](Self::start), with `.env` holding `env_text` when given: the bots are stamped
    /// with their own keys' values and the shared keys read from it, as serve's start does
    /// (page plan 3d).
    async fn start_with_env(
        config_text: &str,
        files: &[(&str, &str)],
        env_text: Option<&str>,
    ) -> Watched {
        let root = tempfile::tempdir().expect("tempdir");
        for (path, text) in files {
            write(root.path(), path, text);
        }
        std::fs::write(root.path().join(CONFIG_FILE), config_text).expect("config.toml");
        if let Some(env_text) = env_text {
            std::fs::write(root.path().join(SECRETS_FILE), env_text).expect(".env");
        }
        let mut set = crate::bots::load_bots(config_text, root.path()).expect("the bots load");
        normalise(&mut set, None, None);
        let lookup = |name: &str| secrets::current(root.path(), &BTreeSet::new(), name);
        crate::env::stamp_own_keys(&mut set, &lookup);
        let shared_keys = Arc::new(SharedKeys::at_start_with(&set, &lookup));

        let sqlite = Arc::new(SqliteStore::open(&root.path().join("ns.sqlite")).expect("store"));
        let hub = Hub::new();
        let ingress = hub.ingress();
        let opened = set
            .iter()
            .map(|bot| {
                let channel =
                    super::super::super::open_channel(&hub, &bot.id).expect("an open hub");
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
        let mut runtimes = Runtimes::with_build(shared, recording(sqlite, built.clone()));
        let reconciler = runtimes.reconciler();
        let started = runtimes
            .start(&set, opened, OnRefusal::Exit)
            .await
            .expect("every bot starts");
        assert!(started.refused.is_empty());
        let mut runs = JoinSet::new();
        runs.spawn(runtimes.run());
        tokio::spawn(super::super::super::run_all(runs));

        let said = Arc::new(Mutex::new(Vec::new()));
        let passes = Arc::new(AtomicUsize::new(0));
        let collect = said.clone();
        let bots = BotsWatch {
            reconciler,
            started: set.clone(),
            provider: None,
            model: None,
            refused_at_start: Vec::new(),
            passes: passes.clone(),
            shared_keys,
        };
        watch(
            Files {
                dir: root.path().to_path_buf(),
                from_env_file: BTreeSet::new(),
                running: set.iter().map(|bot| bot.id.clone()).collect(),
            },
            None,
            Some(bots),
            Arc::new(move |line: &str| collect.lock().expect("the lines").push(line.to_string())),
        )
        .expect("the watch starts");
        let watched = Watched {
            root,
            hub,
            _ingress: ingress,
            started: set,
            built,
            said,
            passes,
        };
        watched.passed(0).await;
        watched
    }

    /// Writes `text` to `path` under the folder, making its folders.
    fn write(&self, path: &str, text: &str) {
        write(self.root.path(), path, text);
    }

    /// Saves `config.toml` by rename, as the settings page does.
    fn save_config(&self, text: &str) {
        let saving = self.root.path().join("config.toml.saving");
        std::fs::write(&saving, text).expect("write");
        std::fs::rename(&saving, self.root.path().join(CONFIG_FILE)).expect("rename");
    }

    fn passes(&self) -> usize {
        self.passes.load(Ordering::SeqCst)
    }

    /// Waits until a pass after the first `after` has ended.
    async fn passed(&self, after: usize) {
        until("a pass of the watch", || self.passes() > after).await;
    }

    /// The personas `bot` was built with, in order.
    fn builds(&self, bot: &str) -> Vec<String> {
        self.built
            .lock()
            .expect("the build list")
            .iter()
            .filter(|(id, _)| id == bot)
            .map(|(_, persona)| persona.clone())
            .collect()
    }

    /// The lines said that contain `part`.
    fn said(&self, part: &str) -> Vec<String> {
        self.said
            .lock()
            .expect("the lines")
            .iter()
            .filter(|line| line.contains(part))
            .cloned()
            .collect()
    }
}

fn write(root: &Path, path: &str, text: &str) {
    let path = root.join(path);
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder).expect("the folders");
    }
    std::fs::write(&path, text).expect("write");
}

/// Waits until `done` holds, or fails the test after `T`.
async fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + T;
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// An edit to a file in a bot's own folder (`bots/acme/flows/orders/1.json`, four folders down)
/// rebuilds that bot, and no other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_in_a_bot_s_own_folder_rebuilds_only_that_bot() {
    let orders = "bots/acme/flows/orders/1.json";
    let w = Watched::start(
        &config(
            LISTEN,
            "",
            "[[bots]]\nid = \"acme\"\nflow = \"orders\"\n[[bots]]\nid = \"globex\"\n",
        ),
        &[(orders, &flow("orders", "first"))],
    )
    .await;
    let before = w.passes();

    w.write(orders, &flow("orders", "second"));
    until("acme's rebuild", || w.builds("acme").len() == 2).await;
    w.passed(before).await;
    assert_eq!(w.builds("globex").len(), 1, "globex is not rebuilt");
    assert_eq!(w.said("bot acme runs its change").len(), 1);
    assert!(w.said("globex").is_empty(), "{:?}", w.said(""));
}

/// An edit to a shared library file (`personas/house.md`) rebuilds the bots that use it with the
/// new text, and not the bot that does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shared_library_edit_rebuilds_the_bots_that_use_it() {
    let house = "personas/house.md";
    let w = Watched::start(
        &config(
            LISTEN,
            "",
            "[[bots]]\nid = \"acme\"\npersona = \"house\"\n\
             [[bots]]\nid = \"globex\"\npersona = \"house\"\n\
             [[bots]]\nid = \"initech\"\npersona_text = \"Initech's own voice.\"\n",
        ),
        &[(house, "The house voice.\n")],
    )
    .await;
    let before = w.passes();

    w.write(house, "The new house voice.\n");
    until("acme's and globex's rebuilds", || {
        w.builds("acme").len() == 2 && w.builds("globex").len() == 2
    })
    .await;
    w.passed(before).await;
    for bot in ["acme", "globex"] {
        assert_eq!(
            w.builds(bot).last().map(String::as_str),
            Some("The new house voice."),
            "{bot} is built with the new text"
        );
    }
    assert_eq!(w.builds("initech").len(), 1, "initech is not rebuilt");
}

/// Hazard 2: the evolution pass's writes do not wake the watch. Its learned rules and ledger,
/// configured under `bots/`, written by its own atomic writer (a temporary file renamed into
/// place), and a learned file at the default place beside `config.toml`, start no pass and so no
/// reconcile. Another file in the same folder does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_evolution_pass_s_files_start_no_reconcile() {
    let w = Watched::start(
        &config(
            LISTEN,
            "[evolution]\nlearned_path = \"bots/state/learned.toml\"\n\
             ledger_path = \"bots/state/ledger.json\"\n",
            "[[bots]]\nid = \"acme\"\n",
        ),
        &[("bots/state/notes.txt", "kept by hand")],
    )
    .await;
    let evolution = &w.started[0].app.evolution;
    let learned = w.root.path().join(&evolution.learned_path);
    let ledger = w.root.path().join(&evolution.ledger_path);
    assert!(learned.starts_with(w.root.path().join("bots").join("state")));
    let before = w.passes();

    nsevolution::files::save_rules_atomic(&learned, &nscore::LearnedRules::default())
        .expect("the learned rules");
    nsevolution::ledger::Ledger::default()
        .save_atomic(&ledger)
        .expect("the ledger");
    nsevolution::files::save_rules_atomic(
        &w.root.path().join("learned.acme.toml"),
        &nscore::LearnedRules::default(),
    )
    .expect("the default place");
    tokio::time::sleep(QUIET).await;
    assert_eq!(w.passes(), before, "no pass, so no reconcile");
    assert_eq!(w.builds("acme").len(), 1);

    w.write("bots/state/notes.txt", "changed by hand");
    w.passed(before).await;
}

/// A new `bots/<id>/` folder and its `[[bots]]` entry add the bot: it is built from its own
/// folder, its queue is open, and the running bot is not rebuilt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_bot_folder_and_its_entry_add_the_bot() {
    let w = Watched::start(&config(LISTEN, "", "[[bots]]\nid = \"acme\"\n"), &[]).await;
    assert!(w.hub.sender_for("globex").is_none());

    w.write(
        "bots/globex/flows/orders/1.json",
        &flow("orders", "globex's"),
    );
    w.save_config(&config(
        LISTEN,
        "",
        "[[bots]]\nid = \"acme\"\n[[bots]]\nid = \"globex\"\nflow = \"orders\"\n",
    ));
    until("globex is added", || {
        !w.said("bot globex is added and serves").is_empty()
    })
    .await;
    assert!(w.hub.sender_for("globex").is_some(), "its queue is open");
    assert_eq!(w.builds("globex").len(), 1);
    assert_eq!(w.builds("acme").len(), 1, "acme is not rebuilt");
}

/// A `config.toml` that does not load keeps every bot as it runs and says why once, however
/// often it is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_config_that_does_not_load_keeps_the_bots_and_says_why_once() {
    let w = Watched::start(&config(LISTEN, "", "[[bots]]\nid = \"acme\"\n"), &[]).await;
    let broken = "[[bots]\nid = \"acme\"\n";

    let before = w.passes();
    w.save_config(broken);
    w.passed(before).await;
    let before = w.passes();
    w.save_config(broken);
    w.passed(before).await;

    assert_eq!(
        w.said("do not load").len(),
        1,
        "said once: {:?}",
        w.said("")
    );
    assert!(w.hub.sender_for("acme").is_some(), "acme still runs");
    assert_eq!(w.builds("acme").len(), 1, "and is not rebuilt");
}

/// A changed `[serve] listen` is one "needs a restart" line naming `[serve]`, said once however
/// often the file is saved, and rebuilds no bot.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_serve_listen_needs_a_restart_and_rebuilds_no_bot() {
    let bots = "[[bots]]\nid = \"acme\"\n[[bots]]\nid = \"globex\"\n";
    let w = Watched::start(&config(LISTEN, "", bots), &[]).await;
    let moved = config("127.0.0.1:7395", "", bots);

    let before = w.passes();
    w.save_config(&moved);
    w.passed(before).await;
    let before = w.passes();
    w.save_config(&moved);
    w.passed(before).await;

    let restart = w.said("needs a restart");
    assert_eq!(restart.len(), 1, "{:?}", w.said(""));
    assert!(restart[0].contains("[serve]"), "{restart:?}");
    assert_eq!(w.builds("acme").len(), 1, "acme is not rebuilt");
    assert_eq!(w.builds("globex").len(), 1, "globex is not rebuilt");
}

/// Page plan O4: a bot's own key changed in `.env` rebuilds that bot; a shared one needs a restart.
mod keys;
/// One-process plan C2b: saves through the settings page, applied by this same watch.
mod saves;
