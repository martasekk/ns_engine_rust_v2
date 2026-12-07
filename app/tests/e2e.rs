#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
use nscore::*;
use nsengine::script::{EchoTool, ScriptedEmitter};
use nsengine::store::NoopConsolidator;
use nsengine::turn::{Engine, EngineConfig};
use nsmemory_sqlite::SqliteStore;
use std::sync::Arc;

struct NullChannel;
#[async_trait::async_trait]
impl Channel for NullChannel {
    async fn recv(&self) -> Result<Incoming, ChannelError> {
        Err(ChannelError::Closed)
    }
    async fn send(&self, _s: &SessionId, _t: &str) -> Result<(), ChannelError> {
        Ok(())
    }
}

#[tokio::test]
async fn full_turn_persists_to_sqlite_and_chain_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e2e.sqlite");
    let sid = SessionId("cli".into());

    // Turn 1 against a fresh store
    {
        let store = Arc::new(SqliteStore::open(&path).unwrap());
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(vec![Proposal {
            rationale: "echo it".into(),
            action: "echo".into(),
            args: serde_json::json!({"text": "hello"}),
        }])));
        b.set_memory(store);
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        let e = Engine::with_clock(
            b.build().unwrap(),
            EngineConfig::default(),
            Box::new(|| Timestamp(42)),
        );
        let reply = e
            .run_turn(Incoming::text(sid.clone(), "say hello".into()))
            .await
            .unwrap();
        assert!(reply.contains("echo: hello"));
    }

    // Reopen: log is intact, verifies, and a second turn continues it
    {
        let store = Arc::new(SqliteStore::open(&path).unwrap());
        let events = store.load(&sid).await.unwrap();
        assert!(!events.is_empty());
        assert!(EventLog::from_events(sid.clone(), events.clone())
            .verify_chain()
            .is_ok());
        assert_eq!(events.last().unwrap().turn, 1);

        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(vec![]))); // respond_directly
        b.set_memory(store.clone());
        b.set_channel(Box::new(NullChannel));
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        let e = Engine::with_clock(
            b.build().unwrap(),
            EngineConfig::default(),
            Box::new(|| Timestamp(43)),
        );
        e.run_turn(Incoming::text(sid.clone(), "and again".into()))
            .await
            .unwrap();

        let events = store.load(&sid).await.unwrap();
        assert_eq!(events.last().unwrap().turn, 2);
        assert!(EventLog::from_events(sid, events).verify_chain().is_ok());
    }
}

/// A `ScriptedEmitter` that yields to the scheduler before answering, so two
/// turns started together both load the log before either appends to it.
struct YieldingEmitter(ScriptedEmitter);
#[async_trait::async_trait]
impl Emitter for YieldingEmitter {
    async fn propose(
        &self,
        ctx: EmitterContext,
        legal: &LegalActionSet,
    ) -> Result<Proposal, EmitError> {
        tokio::task::yield_now().await;
        self.0.propose(ctx, legal).await
    }
}

/// Findings 2026-09-10 §2.2 (many conversations at once). Two turns for one
/// session that overlap both number themselves turn 1 and assign the same
/// event ids; `SqliteStore::append` keeps only ids above the stored maximum,
/// so whichever turn appends second vanishes with no error — after its reply
/// was already returned to the user. Which one that is depends on the
/// scheduler (`tokio::join!` rotates its polling order; in the first run it
/// was the *first* message that disappeared), so the assertions name no
/// loser: exactly one of the two survives, the other is nowhere, and the log
/// looks healthy. Nothing enforces "one turn at a time per session" today
/// except the serial loop in `Engine::run`. Phase 2's dispatcher inverts this
/// test: through a per-session mailbox the same two messages become turns 1
/// and 2.
#[tokio::test]
async fn two_overlapping_turns_on_one_session_lose_one_silently() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("overlap.sqlite")).unwrap());
    let sid = SessionId("one".into());
    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(YieldingEmitter(ScriptedEmitter::new(vec![]))));
    b.set_memory(store.clone());
    b.set_channel(Box::new(NullChannel));
    b.set_consolidator(Box::new(NoopConsolidator));
    let e = Engine::with_clock(
        b.build().unwrap(),
        EngineConfig::default(),
        Box::new(|| Timestamp(42)),
    );

    let first = Incoming::text(sid.clone(), "first message".into());
    let second = Incoming::text(sid.clone(), "second message".into());
    let (r1, r2) = tokio::join!(e.run_turn(first), e.run_turn(second));
    // Both messages were answered ...
    assert!(!r1.unwrap().is_empty());
    assert!(!r2.unwrap().is_empty());

    // ... and only one turn exists.
    let events = store.load(&sid).await.unwrap();
    let said: Vec<&str> = events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::UserSaid { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        said.len(),
        1,
        "exactly one of the two turns was recorded: {said:?}"
    );
    let lost = match said[0] {
        "first message" => "second message",
        "second message" => "first message",
        other => panic!("a message nobody sent: {other}"),
    };
    assert_eq!(events.last().unwrap().turn, 1, "the survivor is turn 1");
    let dumped = serde_json::to_string(&events).unwrap();
    assert!(!dumped.contains(lost), "no trace of the lost turn anywhere");
    assert!(
        EventLog::from_events(sid, events).verify_chain().is_ok(),
        "the surviving log looks perfectly healthy"
    );
}

/// Multi-conversation plan Phase 3: `ns-app serve` is the chat assembly on a
/// `TcpChannel`. A scripted engine on a loopback port answers one client
/// through the dispatcher — the hello, one `{"text":…}`, one
/// `{"session":…,"text":…}` back — and the turn is in the store under the
/// client's session. The run does not end when the client leaves (a server
/// outlives its clients by design), so it is aborted, not awaited.
#[tokio::test]
async fn serve_answers_a_tcp_client_through_the_dispatcher() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(SqliteStore::open(&dir.path().join("serve.sqlite")).unwrap());
    let listener = nschannel_tcp::TcpChannel::bind_shared("127.0.0.1:0", "t0k".into(), 8, false)
        .await
        .unwrap();
    let addr = listener.local_addr();

    // The company's queue is opened first, as `serve` opens it at startup
    // (`local` is the company a shared-token listener speaks for). The
    // client then speaks before the engine exists: its line waits in the
    // queue, and the engine is built on that company's own channel.
    let channel = listener
        .hub()
        .open("local")
        .expect("an open hub opens a company once");
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let (r, mut w) = stream.into_split();
    w.write_all(b"{\"token\":\"t0k\",\"session\":\"s1\"}\n{\"text\":\"hi\"}\n")
        .await
        .unwrap();

    let mut b = HarnessBuilder::new();
    b.set_emitter(Box::new(ScriptedEmitter::new(vec![])));
    b.set_memory(store.clone());
    b.set_shared_channel(channel);
    b.set_consolidator(Box::new(NoopConsolidator));
    let e = Engine::with_clock(
        b.build().unwrap(),
        EngineConfig {
            // As `serve` configures it (`factory::fact_scope`): each customer its own fact
            // scope, the session id without its bot.
            scope_for: Arc::new(|sid| {
                sid.0
                    .split_once('/')
                    .map_or(sid.0.clone(), |(_bot, rest)| rest.to_string())
            }),
            max_echo_ratio: 1.1,
            ..EngineConfig::default()
        },
        Box::new(|| Timestamp(42)),
    );
    let run = tokio::spawn(e.run());

    let mut reader = BufReader::new(r);
    let mut line = String::new();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        reader.read_line(&mut line),
    )
    .await
    .expect("a reply in time")
    .unwrap();
    let reply: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
    assert_eq!(reply["session"], "local/shared/s1");
    let text = reply["text"].as_str().unwrap();
    assert!(
        text.starts_with("TRACE:"),
        "the scripted replier answered: {text}"
    );
    drop(reader);
    drop(w);

    // The turn is in the store, under the client's session.
    let events = store
        .load(&SessionId("local/shared/s1".into()))
        .await
        .unwrap();
    assert_eq!(events.last().map(|e| e.turn), Some(1));
    assert!(!run.is_finished(), "the server outlives its client");
    run.abort();
    // The listener is the caller's for the whole run, as it is in `serve`.
    drop(listener);
}

/// Multi-tenant plan B9, the end to end for Part B: one port, two companies,
/// two personas, two stores.
///
/// Each client presents its own company's token, the listener hands each
/// company its own inbound queue, and a dispatcher per company drains it -
/// the shape `serve` runs: one dispatcher per company. What is proven
/// here is the isolation the shard exists for: each client gets the reply
/// only its own company's engine could have produced, and each company's
/// store holds its own turn and nothing of the other's.
///
/// The personas are scripted rather than configured, because what a company
/// says is all a client can observe of it: acme echoes "acme speaking",
/// globex echoes "globex speaking", and neither string may reach the other's
/// client or the other's database.
#[tokio::test]
async fn one_process_serves_two_tenants_with_different_personas_over_one_port() {
    use nsidentity::{Denied, Hello, Identity, IdentityResolver, Trust};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    /// A token per company, which is all identity has to do here: Part A
    /// proves the JWT path, and this test is about what happens once a
    /// connection is known to speak for a company.
    struct PerTenantToken;
    #[async_trait::async_trait]
    impl IdentityResolver<Hello> for PerTenantToken {
        async fn resolve(&self, hello: Hello) -> Result<Identity, Denied> {
            let tenant = match hello.token.as_str() {
                "acme-token" => "acme",
                "globex-token" => "globex",
                _ => return Err(Denied::UnknownBot { bot: hello.token }),
            };
            Ok(Identity {
                bot: tenant.to_string(),
                session: nsidentity::session_id(tenant, "u1"),
                trust: Trust::Verified,
            })
        }
        fn describe(&self) -> &str {
            "per-tenant token (test)"
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let listener = nschannel_tcp::TcpChannel::bind_with(
        "127.0.0.1:0",
        Arc::new(PerTenantToken),
        8,
        false,
        nschannel_tcp::HELLO_TIMEOUT,
    )
    .await
    .unwrap();
    let addr = listener.local_addr();

    // Each company's queue is opened first, as `serve` opens them at
    // startup. Both clients then speak before either engine exists: the
    // listener queues each company's message, and the engines are built
    // after.
    let mut opened = Vec::new();
    for tenant in ["acme", "globex"] {
        let channel = listener
            .hub()
            .open(tenant)
            .expect("an open hub opens each company once");
        opened.push((tenant.to_string(), channel));
    }
    let mut clients = Vec::new();
    for token in ["acme-token", "globex-token"] {
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (r, mut w) = stream.into_split();
        w.write_all(
            format!("{{\"token\":\"{token}\"}}\n{{\"text\":\"who are you\"}}\n").as_bytes(),
        )
        .await
        .unwrap();
        clients.push((BufReader::new(r), w));
    }

    // Each company gets an engine of its own, on its own opened channel.
    let mut stores = std::collections::HashMap::new();
    let mut runs = Vec::new();
    for (tenant, channel) in opened {
        let store =
            Arc::new(SqliteStore::open(&dir.path().join(format!("{tenant}.sqlite"))).unwrap());
        let mut b = HarnessBuilder::new();
        b.set_emitter(Box::new(ScriptedEmitter::new(vec![Proposal {
            rationale: "the company answers".into(),
            action: "echo".into(),
            args: serde_json::json!({ "text": format!("{tenant} speaking") }),
        }])));
        b.set_memory(store.clone());
        b.set_shared_channel(channel.clone());
        b.set_consolidator(Box::new(NoopConsolidator));
        b.add_tool(Arc::new(EchoTool::new()));
        let engine = Arc::new(Engine::with_clock(
            b.build().unwrap(),
            EngineConfig {
                // As `serve` configures it (`factory::fact_scope`): each customer its own fact
                // scope, the session id without its bot.
                scope_for: Arc::new(|sid| {
                    sid.0
                        .split_once('/')
                        .map_or(sid.0.clone(), |(_bot, rest)| rest.to_string())
                }),
                max_echo_ratio: 1.1,
                ..EngineConfig::default()
            },
            Box::new(|| Timestamp(42)),
        ));
        stores.insert(tenant.clone(), store);
        runs.push(tokio::spawn(
            nsengine::dispatch::Dispatcher::new(engine, channel, 1).run(),
        ));
    }

    for ((mut reader, w), tenant) in clients.into_iter().zip(["acme", "globex"]) {
        let mut line = String::new();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            reader.read_line(&mut line),
        )
        .await
        .expect("a reply in time")
        .unwrap();
        let reply: serde_json::Value = serde_json::from_str(line.trim()).unwrap();
        assert_eq!(reply["session"], format!("{tenant}/web/u1"));
        let text = reply["text"].as_str().unwrap();
        let other = if tenant == "acme" { "globex" } else { "acme" };
        assert!(text.contains(tenant), "{tenant} got: {text}");
        assert!(!text.contains(other), "{tenant} saw {other}: {text}");
        drop(reader);
        drop(w);
    }

    for (tenant, store) in &stores {
        let events = store
            .load(&SessionId(format!("{tenant}/web/u1")))
            .await
            .unwrap();
        assert_eq!(events.last().map(|e| e.turn), Some(1));
        let other = if tenant == "acme" { "globex" } else { "acme" };
        let dumped = serde_json::to_string(&events).unwrap();
        assert!(!dumped.contains(other), "{tenant}'s store holds {other}");
    }
    for run in runs {
        assert!(!run.is_finished(), "a company's engine outlives its client");
        run.abort();
    }
}
