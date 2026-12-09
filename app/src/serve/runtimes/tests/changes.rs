//! One-process plan B4b: change and remove, one task per bot (S4), with engines that really run
//! a turn. They are built by the runtimes' seam ([`Runtimes::with_build`]) with a scripted model
//! that answers `<persona>: <message>`, so a reply names the engine that wrote it, and that
//! parks any message starting with "park" until the test releases it.

use super::super::super::{run_all, RunStop};
use super::super::*;
use crate::config::AuthMode;
use nschannel_http::platform::{MockReplyTransport, Platform};
use nschannel_http::whatsapp::{Account, Number, WhatsApp};
use nscore::{
    Emission, EmitError, Emitter, EmitterContext, HarnessBuilder, Inbox, InboxFrom, InboxMessage,
    Incoming, LegalActionSet, Proposal, SessionId, Timestamp, Usage,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Semaphore;

const KEY: &str = "NS_TEST_B4B_KEY";
/// How long a test waits for something that should happen.
const T: Duration = Duration::from_secs(10);
/// How long a test waits for something that must not happen.
const QUIET: Duration = Duration::from_millis(300);
/// A persona whose build the scripted builder refuses.
const BROKEN: &str = "broken";
/// A persona whose engine may make one model call, so its second turn fails the dispatcher.
const METERED: &str = "metered";
/// The WhatsApp customer every platform message comes from.
const CUSTOMER: &str = "15551234567";

/// Keys from this table only: no test here reads or writes the process environment.
fn keys(name: &str) -> Option<String> {
    (name == KEY).then(|| "the b4b signing key".to_string())
}

/// What the scripted engines share with the test.
struct Script {
    /// A parked turn waits for one permit.
    gate: Semaphore,
    /// `<persona>: <message>` of each turn as it parks.
    parked: mpsc::UnboundedSender<String>,
    /// How many engines were built.
    builds: AtomicUsize,
}

/// The model: answers `<persona>: <message>`, and books one call per turn.
struct Scripted {
    persona: String,
    script: Arc<Script>,
}

fn respond() -> Proposal {
    Proposal {
        rationale: "the bot answers".into(),
        action: "respond_directly".into(),
        args: serde_json::json!({}),
    }
}

#[async_trait::async_trait]
impl Emitter for Scripted {
    async fn propose(
        &self,
        _ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        Ok(respond())
    }

    async fn propose_or_answer(
        &self,
        ctx: EmitterContext,
        _legal: &LegalActionSet,
    ) -> Result<Emission, EmitError> {
        if let Some(sink) = &ctx.usage {
            sink.record(Usage {
                role: "emitter".into(),
                model: "script".into(),
                prompt_tokens: 0,
                completion_tokens: 0,
                estimated: true,
                attempts: 1,
                latency_ms: 0,
                tools_tokens: 0,
                cached_tokens: 0,
            });
        }
        let answer = format!("{}: {}", self.persona, ctx.user_text);
        if ctx.user_text.starts_with("park") {
            let _ = self.script.parked.send(answer.clone());
            if let Ok(permit) = self.script.gate.acquire().await {
                permit.forget();
            }
        }
        Ok(Emission {
            proposal: respond(),
            answer: Some(answer),
            say: None,
        })
    }
}

/// The seam: an engine as serve runs it, answering through [`Scripted`] on the one store.
fn scripted(store: Arc<SqliteStore>, script: Arc<Script>) -> Build {
    Arc::new(
        move |bot: BotConfig, channel: Arc<dyn Channel>| -> Building {
            let store = store.clone();
            let script = script.clone();
            Box::pin(async move {
                let persona = bot.app.persona.text.clone();
                if persona == BROKEN {
                    return Err(StartupError::Config(format!("{} does not build", bot.id)));
                }
                script.builds.fetch_add(1, Ordering::SeqCst);
                let mut b = HarnessBuilder::new();
                b.set_emitter(Box::new(Scripted {
                    persona: persona.clone(),
                    script,
                }));
                b.set_memory(store);
                b.set_shared_channel(channel.clone());
                b.set_consolidator(Box::new(nsengine::store::NoopConsolidator));
                b.add_tool(Arc::new(nsengine::script::EchoTool::new()));
                let engine = nsengine::turn::Engine::new(
                    b.build().expect("the parts build"),
                    nsengine::turn::EngineConfig {
                        // A reply quoting the message is what this double does, not an echo.
                        max_echo_ratio: 1.1,
                        max_requests: (persona == METERED).then_some(1),
                        ..nsengine::turn::EngineConfig::default()
                    },
                );
                Ok(factory::BuiltBot {
                    engine: Arc::new(engine),
                    channel,
                    worker_slots: 4,
                })
            })
        },
    )
}

/// The WhatsApp account: 111 reaches acme, 222 reaches globex.
fn adapter() -> WhatsApp {
    WhatsApp::new(
        Account {
            access_token: "graph-token".into(),
            app_secret: "app-secret".into(),
        },
        vec![
            Number {
                phone_number_id: "111".into(),
                bot: "acme".into(),
            },
            Number {
                phone_number_id: "222".into(),
                bot: "globex".into(),
            },
        ],
        "verify-me".into(),
    )
}

/// Everything a test holds besides the runtimes.
struct Fixture {
    root: tempfile::TempDir,
    hub: Arc<Hub>,
    /// The one way in: dropping it shuts the hub down.
    _ingress: nschannel_hub::Ingress,
    sqlite: Arc<SqliteStore>,
    transport: Arc<MockReplyTransport>,
    whatsapp: Arc<PlatformEndpoint>,
    script: Arc<Script>,
    parked: mpsc::UnboundedReceiver<String>,
}

impl Fixture {
    fn new() -> Self {
        Self::on_a_hub(|_| Hub::new())
    }

    /// The fixture on a hub that stores session messages in the store's inbox, as serve's does
    /// (one-process plan D5).
    fn with_inbox() -> Self {
        Self::on_a_hub(|sqlite| Hub::with_inbox(sqlite))
    }

    fn on_a_hub(hub: impl FnOnce(Arc<SqliteStore>) -> Arc<Hub>) -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let sqlite = Arc::new(SqliteStore::open(&root.path().join("ns.sqlite")).expect("store"));
        let hub = hub(sqlite.clone());
        let ingress = hub.ingress();
        let transport = MockReplyTransport::new(vec![]);
        let whatsapp = PlatformEndpoint::new(
            nschannel_http::whatsapp::CHANNEL,
            transport.clone(),
            sqlite.clone(),
        );
        whatsapp.open_with(Arc::new(adapter()));
        let (parked_tx, parked) = mpsc::unbounded_channel();
        let script = Arc::new(Script {
            gate: Semaphore::new(0),
            parked: parked_tx,
            builds: AtomicUsize::new(0),
        });
        Self {
            root,
            hub,
            _ingress: ingress,
            sqlite,
            transport,
            whatsapp,
            script,
            parked,
        }
    }

    /// `bots` as `(id, persona)`: web bots under JWT auth, normalised as serve loads them.
    fn bots(&self, bots: &[(&str, &str)]) -> Vec<BotConfig> {
        let mut base = format!(
            "[llm]\nprovider = \"ollama\"\n\
             [serve]\nlisten = \"127.0.0.1:7392\"\n\
             [store]\npath = {:?}\n",
            self.root.path().join("ns.sqlite").display().to_string(),
        );
        for (id, _) in bots {
            base.push_str(&format!("[[bots]]\nid = {id:?}\n"));
        }
        let mut set = crate::bots::load_bots(&base, self.root.path()).expect("the fixture bots");
        for (bot, (_, persona)) in set.iter_mut().zip(bots) {
            bot.web = true;
            bot.app.serve.auth = AuthMode::Jwt;
            bot.app.auth.signing_key_envs = vec![KEY.into()];
            bot.app.persona.text = (*persona).to_string();
        }
        set
    }

    /// Serve started with `set` through the scripted seam, its reconcile task running under
    /// `run_all` as serve runs it.
    async fn serve(
        &self,
        set: &[BotConfig],
    ) -> (Reconciler, tokio::task::JoinHandle<Result<(), RunStop>>) {
        let mut runtimes = self.runtimes(set, Arc::new(keys), |build| build);
        let started = runtimes
            .start(set, self.opened(set), OnRefusal::Exit)
            .await
            .expect("every bot starts");
        assert!(started.refused.is_empty());
        let reconciler = runtimes.reconciler();
        let mut runs = JoinSet::new();
        runs.spawn(runtimes.run());
        (reconciler, tokio::spawn(run_all(runs)))
    }

    /// `set`'s queues, opened as serve opens them before the bind.
    fn opened(&self, set: &[BotConfig]) -> HashMap<String, Arc<dyn Channel>> {
        set.iter()
            .map(|bot| {
                let channel =
                    super::super::super::open_channel(&self.hub, &bot.id).expect("an open hub");
                (bot.id.clone(), channel)
            })
            .collect()
    }

    /// Runtimes over this fixture, with a resolver made over `set` as serve makes it, reading
    /// `keys`, and the scripted seam as `wrap` makes it.
    fn runtimes(
        &self,
        set: &[BotConfig],
        keys: Keys,
        wrap: impl FnOnce(Build) -> Build,
    ) -> Runtimes {
        let auth = Arc::new(ServeAuth::new(set, &*keys).expect("the resolver"));
        let shared = Shared {
            hub: self.hub.clone(),
            sqlite: self.sqlite.clone(),
            shard: ShardSlots::new(8),
            addr: "127.0.0.1:9".parse().expect("a literal address"),
            platforms: vec![self.whatsapp.clone()],
            auth,
            own_keys: keys.clone(),
            keys,
            max_requests: None,
        };
        let build = wrap(scripted(self.sqlite.clone(), self.script.clone()));
        Runtimes::with_build(shared, build)
    }

    /// A window on `bot`'s session for `user`, and what reaches it.
    fn window(
        &self,
        bot: &str,
        user: &str,
    ) -> (
        SessionId,
        nschannel_hub::SinkHandle,
        mpsc::Receiver<Arc<nschannel_hub::Outgoing>>,
    ) {
        let session = SessionId(format!("{bot}/web/{user}"));
        let (sink, replies) = self.hub.attach(&session);
        (session, sink, replies)
    }

    /// `text` into `session`'s bot's queue, as a window hands it over.
    async fn say(&self, session: &SessionId, text: &str) {
        let bot = session
            .0
            .split('/')
            .next()
            .expect("a bot in the session id");
        let tx = self.hub.sender_for(bot).expect("the bot's queue is open");
        assert!(
            self.hub
                .hand_over(&tx, Incoming::text(session.clone(), text.into()))
                .await,
            "{text} is taken"
        );
    }

    /// The next turn to park, as `<persona>: <message>`.
    async fn parked(&mut self) -> String {
        tokio::time::timeout(T, self.parked.recv())
            .await
            .expect("a turn parks in time")
            .expect("the script is held")
    }

    /// Lets one parked turn go on.
    fn release(&self) {
        self.script.gate.add_permits(1);
    }

    fn builds(&self) -> usize {
        self.script.builds.load(Ordering::SeqCst)
    }

    /// A platform message from the customer to `number`, stored for `bot` as the webhook stores
    /// it.
    async fn store_row(&self, bot: &str, number: &str, id: &str, text: &str) {
        let message = InboxMessage {
            bot: bot.into(),
            message_id: id.into(),
            from: InboxFrom::Platform {
                platform: nschannel_http::whatsapp::CHANNEL.into(),
                customer: CUSTOMER.into(),
                phone: Some(CUSTOMER.into()),
                business: number.into(),
            },
            text: text.into(),
            answer: None,
            at: nscore::now_ms() / 1000,
        };
        let stored = self
            .sqlite
            .receive(&[message], Timestamp(nscore::now_ms()))
            .await
            .expect("stored");
        assert_eq!(stored, 1);
    }

    /// How many of `bot`'s platform messages wait in the inbox.
    async fn waiting(&self, bot: &str) -> usize {
        self.sqlite
            .waiting(nschannel_http::whatsapp::CHANNEL, bot, None, 100)
            .await
            .expect("the inbox reads")
            .len()
    }

    /// The texts sent to the customer from `number`, in order.
    fn sent_from(&self, number: &str) -> Vec<String> {
        self.transport
            .sent()
            .iter()
            .filter(|(url, _)| url.contains(&format!("/{number}/messages")))
            .map(|(_, body)| {
                body["text"]["body"]
                    .as_str()
                    .unwrap_or_else(|| panic!("a text reply: {body}"))
                    .to_string()
            })
            .collect()
    }
}

/// The next reply that reaches a window.
async fn reply(replies: &mut mpsc::Receiver<Arc<nschannel_hub::Outgoing>>) -> String {
    tokio::time::timeout(T, replies.recv())
        .await
        .expect("a reply in time")
        .expect("the window is held")
        .reply
        .text
        .clone()
}

/// Waits until `done` holds, or fails the test after `T`.
async fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + T;
    while !done() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// One bot's outcome in a report, by id.
fn outcome<'a>(report: &'a [(BotId, BotOutcome)], bot: &str) -> &'a BotOutcome {
    report
        .iter()
        .find(|(id, _)| id.as_str() == bot)
        .map(|(_, outcome)| outcome)
        .unwrap_or_else(|| panic!("{bot} is in the report"))
}

/// A bot the files gain while serve runs is added, its queue opened, and it answers; the bot
/// already running is unchanged.
#[tokio::test]
async fn a_bot_added_by_a_reconcile_answers() {
    let f = Fixture::new();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;

    let report = reconciler
        .reconcile(f.bots(&[("acme", "calm"), ("globex", "brisk")]), T)
        .await
        .expect("reconciled");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Unchanged));
    assert!(matches!(outcome(&report, "globex"), BotOutcome::Applied));

    let (session, _sink, mut replies) = f.window("globex", "u1");
    f.say(&session, "hello").await;
    assert_eq!(reply(&mut replies).await, "brisk: hello");
}

/// A changed persona: the next turn is the new engine's.
#[tokio::test]
async fn a_changed_persona_answers_the_next_turn() {
    let f = Fixture::new();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;
    let (session, _sink, mut replies) = f.window("acme", "u1");
    f.say(&session, "one").await;
    assert_eq!(reply(&mut replies).await, "calm: one");

    let report = reconciler
        .reconcile(f.bots(&[("acme", "brisk")]), T)
        .await
        .expect("reconciled");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));

    f.say(&session, "two").await;
    assert_eq!(reply(&mut replies).await, "brisk: two");
}

/// A change whose build fails is refused with the build's error, and the old engine answers
/// on; the bot still runs its old config.
#[tokio::test]
async fn a_build_that_fails_keeps_the_old_engine_answering() {
    let f = Fixture::new();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;

    let report = reconciler
        .reconcile(f.bots(&[("acme", BROKEN)]), T)
        .await
        .expect("reconciled");
    match outcome(&report, "acme") {
        BotOutcome::Refused(why) => {
            assert!(matches!(**why, AddError::Build(_)), "{why}");
            assert!(why.to_string().contains("acme does not build"), "{why}");
        }
        other => panic!("a failing build must be refused: {other:?}"),
    }

    let (session, _sink, mut replies) = f.window("acme", "u1");
    f.say(&session, "still there?").await;
    assert_eq!(reply(&mut replies).await, "calm: still there?");
    let report = reconciler
        .reconcile(f.bots(&[("acme", "calm")]), T)
        .await
        .expect("reconciled");
    assert!(
        matches!(outcome(&report, "acme"), BotOutcome::Unchanged),
        "the old config is what runs"
    );
}

/// S4: while globex drains a parked turn for its change, a change to acme is applied at once.
#[tokio::test]
async fn a_change_to_one_bot_is_applied_while_another_drains() {
    let mut f = Fixture::new();
    let (reconciler, _serving) = f
        .serve(&f.bots(&[("acme", "calm"), ("globex", "calm")]))
        .await;
    let (globex, _g, mut globex_replies) = f.window("globex", "u1");
    f.say(&globex, "park").await;
    assert_eq!(f.parked().await, "calm: park");

    let slow = {
        let reconciler = reconciler.clone();
        let wanted = f.bots(&[("acme", "calm"), ("globex", "brisk")]);
        tokio::spawn(async move { reconciler.reconcile(wanted, T).await })
    };
    until("globex's new engine", || f.builds() == 3).await;

    let report = reconciler
        .reconcile(
            f.bots(&[("acme", "brisk"), ("globex", "brisk")]),
            Duration::from_secs(3),
        )
        .await
        .expect("reconciled");
    assert!(
        matches!(outcome(&report, "acme"), BotOutcome::Applied),
        "acme is not held up by globex's drain"
    );
    assert!(
        matches!(outcome(&report, "globex"), BotOutcome::Restarting),
        "globex still drains"
    );
    assert!(!slow.is_finished(), "globex's change waits for its turn");
    let (acme, _a, mut acme_replies) = f.window("acme", "u1");
    f.say(&acme, "now").await;
    assert_eq!(reply(&mut acme_replies).await, "brisk: now");

    f.release();
    assert_eq!(reply(&mut globex_replies).await, "calm: park");
    let report = tokio::time::timeout(T, slow)
        .await
        .expect("globex's change ends")
        .expect("the task")
        .expect("reconciled");
    assert!(matches!(outcome(&report, "globex"), BotOutcome::Applied));
    f.say(&globex, "after").await;
    assert_eq!(reply(&mut globex_replies).await, "brisk: after");
}

/// S3: a removed bot answers every message already in its queue with its old engine; a
/// platform message stored after the removal waits in the inbox, and is answered once the bot
/// is added again.
#[tokio::test]
async fn a_removed_bot_answers_its_queue_and_a_later_platform_message_waits_for_a_re_add() {
    let mut f = Fixture::new();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;
    let (session, _sink, mut replies) = f.window("acme", "u1");
    f.say(&session, "park").await;
    assert_eq!(f.parked().await, "calm: park");
    f.say(&session, "one").await;
    f.say(&session, "two").await;

    let removal = {
        let reconciler = reconciler.clone();
        tokio::spawn(async move { reconciler.reconcile(Vec::new(), T).await })
    };
    until("acme's queue to close", || {
        f.hub.sender_for("acme").is_none()
    })
    .await;
    f.store_row("acme", "111", "wamid.later", "later").await;

    f.release();
    for wanted in ["calm: park", "calm: one", "calm: two"] {
        assert_eq!(reply(&mut replies).await, wanted);
    }
    let report = tokio::time::timeout(T, removal)
        .await
        .expect("the removal ends")
        .expect("the task")
        .expect("reconciled");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));

    tokio::time::sleep(QUIET).await;
    assert!(
        f.sent_from("111").is_empty(),
        "nothing answers while acme is gone"
    );
    assert_eq!(
        f.waiting("acme").await,
        1,
        "the later message waits in the inbox"
    );

    let report = reconciler
        .reconcile(f.bots(&[("acme", "calm")]), T)
        .await
        .expect("reconciled");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));
    until("the later message's reply", || {
        !f.sent_from("111").is_empty()
    })
    .await;
    assert_eq!(f.sent_from("111"), ["calm: later"]);
}

/// Hazard 1: across a swap with a turn in flight and messages queued, every message of the
/// session is answered once, in order, and once the new engine answers the old one never does
/// again.
#[tokio::test]
async fn no_message_is_lost_or_reordered_across_a_swap() {
    let mut f = Fixture::new();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;
    let (session, _sink, mut replies) = f.window("acme", "u1");
    f.say(&session, "park").await;
    assert_eq!(f.parked().await, "calm: park");
    for text in ["m1", "m2", "m3"] {
        f.say(&session, text).await;
    }

    let swap = {
        let reconciler = reconciler.clone();
        let wanted = f.bots(&[("acme", "brisk")]);
        tokio::spawn(async move { reconciler.reconcile(wanted, T).await })
    };
    until("the new engine", || f.builds() == 2).await;
    for text in ["m4", "m5"] {
        f.say(&session, text).await;
    }
    f.release();
    let report = tokio::time::timeout(T, swap)
        .await
        .expect("the swap ends")
        .expect("the task")
        .expect("reconciled");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));
    f.say(&session, "m6").await;

    let mut got = Vec::new();
    for _ in 0..7 {
        got.push(reply(&mut replies).await);
    }
    let texts: Vec<&str> = got
        .iter()
        .map(|r| r.split_once(": ").map_or(r.as_str(), |(_, text)| text))
        .collect();
    assert_eq!(
        texts,
        ["park", "m1", "m2", "m3", "m4", "m5", "m6"],
        "{got:?}"
    );
    assert!(
        got[0].starts_with("calm: "),
        "the turn in flight is the old engine's"
    );
    assert!(
        got[6].starts_with("brisk: "),
        "after the swap, the new engine's"
    );
    let first_new = got
        .iter()
        .position(|r| r.starts_with("brisk: "))
        .expect("the new engine answered");
    assert!(
        got[first_new..].iter().all(|r| r.starts_with("brisk: ")),
        "never the old engine after the new one: {got:?}"
    );
    assert!(
        tokio::time::timeout(QUIET, replies.recv()).await.is_err(),
        "no message is answered twice"
    );
}

/// Hazard 9 (M2, M3): acme is removed while its pump is idle and added again. A row handed
/// over before the removal is put back and read by the new pump from the first row; globex's
/// row in flight meanwhile is not put back, and is answered once.
#[tokio::test]
async fn a_re_added_bot_reads_from_the_first_row_and_another_bot_s_row_in_flight_is_answered_once()
{
    let mut f = Fixture::new();
    f.store_row("acme", "111", "wamid.a1", "first").await;
    f.store_row("globex", "222", "wamid.g1", "park").await;
    // Globex first: the first bot listed runs the store-wide upkeep, so removing a first acme
    // would change globex too.
    let (reconciler, _serving) = f
        .serve(&f.bots(&[("globex", "calm"), ("acme", "calm")]))
        .await;
    until("acme's first reply", || f.sent_from("111").len() == 1).await;
    assert_eq!(f.parked().await, "calm: park", "globex's row is in flight");

    // A row handed over to acme whose turn never ran, behind its idle pump.
    f.store_row("acme", "111", "wamid.a2", "second").await;
    let rows = f
        .sqlite
        .waiting(nschannel_http::whatsapp::CHANNEL, "acme", None, 10)
        .await
        .expect("the inbox reads");
    assert_eq!(rows.len(), 1);
    let acme_session = adapter().conversation("acme", CUSTOMER).session;
    let claim = f
        .sqlite
        .claim(rows[0].id, &acme_session, Timestamp(nscore::now_ms()))
        .await
        .expect("claimed");
    assert_eq!(claim, nscore::Claim::Run);

    let report = reconciler
        .reconcile(f.bots(&[("globex", "calm")]), T)
        .await
        .expect("removed");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));
    assert!(matches!(outcome(&report, "globex"), BotOutcome::Unchanged));
    let report = reconciler
        .reconcile(f.bots(&[("globex", "calm"), ("acme", "calm")]), T)
        .await
        .expect("added again");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));

    until("acme's second reply", || f.sent_from("111").len() == 2).await;
    assert_eq!(f.sent_from("111"), ["calm: first", "calm: second"]);

    f.release();
    until("globex's reply", || f.sent_from("222").len() == 1).await;
    tokio::time::sleep(QUIET).await;
    assert_eq!(f.sent_from("222"), ["calm: park"], "answered once");
    assert_eq!(f.waiting("globex").await, 0, "its row was not put back");
}

/// M1: a dispatcher that fails while it drains for a removal still stops serve with its status
/// (3 for a cap).
#[tokio::test]
async fn a_dispatcher_that_fails_during_a_drain_stops_serve_with_its_status() {
    let mut f = Fixture::new();
    let (reconciler, serving) = f.serve(&f.bots(&[("acme", METERED)])).await;
    let (session, _sink, _replies) = f.window("acme", "u1");
    f.say(&session, "park").await;
    assert_eq!(f.parked().await, "metered: park");
    // Its turn would be the engine's second call: over the cap of one.
    f.say(&session, "over the cap").await;

    let _removal = {
        let reconciler = reconciler.clone();
        tokio::spawn(async move { reconciler.reconcile(Vec::new(), T).await })
    };
    until("acme's queue to close", || {
        f.hub.sender_for("acme").is_none()
    })
    .await;
    assert!(!serving.is_finished(), "a removal ends nothing by itself");

    f.release();
    let stop = match tokio::time::timeout(T, serving)
        .await
        .expect("serve stops once the dispatcher fails")
        .expect("the serve task")
    {
        Err(stop) => stop,
        Ok(()) => panic!("a dispatcher that fails must stop serve"),
    };
    assert!(stop.to_string().starts_with("acme:"), "{stop}");
    assert_eq!(stop.code(), 3, "the terminal's status for a cap");
}

/// Two changes to one bot are applied one after another: while the first drains the others
/// wait, and of those only the newest is built.
#[tokio::test]
async fn changes_to_one_bot_wait_for_each_other_and_only_the_newest_waiting_is_applied() {
    let mut f = Fixture::new();
    let (reconciler, _serving) = f.serve(&f.bots(&[("acme", "calm")])).await;
    let (session, _sink, mut replies) = f.window("acme", "u1");
    f.say(&session, "park").await;
    assert_eq!(f.parked().await, "calm: park");

    let first = {
        let reconciler = reconciler.clone();
        let wanted = f.bots(&[("acme", "brisk")]);
        tokio::spawn(async move { reconciler.reconcile(wanted, T).await })
    };
    until("the first change's engine", || f.builds() == 2).await;
    // No patience: each returns once its order is with acme's task.
    for persona in ["stern", "sharp"] {
        let report = reconciler
            .reconcile(f.bots(&[("acme", persona)]), Duration::ZERO)
            .await
            .expect("sent");
        assert!(
            matches!(outcome(&report, "acme"), BotOutcome::Restarting),
            "{persona} waits for the first change"
        );
    }

    f.release();
    assert_eq!(reply(&mut replies).await, "calm: park");
    let report = tokio::time::timeout(T, first)
        .await
        .expect("the first change ends")
        .expect("the task")
        .expect("reconciled");
    assert!(matches!(outcome(&report, "acme"), BotOutcome::Applied));
    let report = reconciler
        .reconcile(f.bots(&[("acme", "sharp")]), T)
        .await
        .expect("reconciled");
    assert!(
        matches!(outcome(&report, "acme"), BotOutcome::Unchanged),
        "the newest change is what runs"
    );
    assert_eq!(
        f.builds(),
        3,
        "calm, brisk and sharp: stern was never built"
    );
    f.say(&session, "next").await;
    assert_eq!(reply(&mut replies).await, "sharp: next");
}

mod inbox;
