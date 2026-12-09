//! Page plan P4 (3j): `ns-app admin` reads the bots' store when its file is there, and makes no
//! store when it is not. Every folder here is a temp folder: no test opens the repository's own
//! `ns.sqlite`.

use super::*;
use nscore::{EventKind, EventLog, MemoryStore, SessionId, Timestamp};
use std::collections::BTreeSet;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// How long a test waits for the page's answer.
const T: std::time::Duration = std::time::Duration::from_secs(10);

/// The page over `root` with `hooks`, served on a loopback port: its address and token.
pub(crate) async fn page_with(
    root: &Path,
    hooks: Arc<dyn nsadmin::ControlHooks>,
) -> (std::net::SocketAddr, String) {
    let bound = bind("127.0.0.1:0", root, &BTreeSet::new())
        .await
        .expect("the page binds");
    let (addr, token) = (bound.local_addr(), bound.token().to_string());
    tokio::spawn(serve(
        bound,
        root.to_path_buf(),
        Arc::new(|_: &str| false),
        hooks,
    ));
    (addr, token)
}

/// One `GET` to the page with its token: the status and the JSON answer.
pub(crate) async fn get(
    addr: std::net::SocketAddr,
    token: &str,
    path: &str,
) -> (u16, serde_json::Value) {
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("the page answers");
    let request = format!(
        "GET {path} HTTP/1.1\r\nhost: page\r\nauthorization: Bearer {token}\r\n\
         connection: close\r\n\r\n"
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

/// One turn in `session`'s log: the customer says `text` a minute ago, the bot answers.
pub(crate) async fn chat(store: &nsmemory_sqlite::SqliteStore, session: &str, text: &str) {
    let session = SessionId(session.into());
    let at = nscore::now_ms() - 60_000;
    let mut log = EventLog::from_events(session.clone(), Vec::new());
    log.append(1, Timestamp(at), EventKind::UserSaid { text: text.into() });
    log.append(
        1,
        Timestamp(at + 1),
        EventKind::Replied {
            text: format!("re: {text}"),
        },
    );
    store
        .append(&session, log.events())
        .await
        .expect("appended");
}

#[tokio::test]
async fn ns_app_admin_without_the_store_file_makes_none_and_answers_503() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        root.path().join("config.toml"),
        "[store]\npath = \"kept.sqlite\"\n",
    )
    .expect("config.toml");
    let hooks = AdminHooks::open(root.path()).await;
    assert!(!root.path().join("kept.sqlite").exists(), "no store made");

    let (addr, token) = page_with(root.path(), Arc::new(hooks)).await;
    let (status, body) = get(addr, &token, "/api/conversations").await;
    assert_eq!(status, 503, "{body}");
    let why = body["error"].as_str().expect("a sentence");
    assert!(why.contains("kept.sqlite"), "{why}");
    assert!(!root.path().join("kept.sqlite").exists(), "still none");
    assert!(!root.path().join("ns.sqlite").exists(), "nor the default");
}

#[tokio::test]
async fn ns_app_admin_lists_the_conversations_its_store_holds() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        root.path().join("config.toml"),
        "[[bots]]\nid = \"sales\"\n",
    )
    .expect("config.toml");
    {
        // A store as serve leaves it, closed before the page opens it.
        let store =
            nsmemory_sqlite::SqliteStore::open(&root.path().join("ns.sqlite")).expect("a store");
        chat(&store, "sales/web/u1", "hello").await;
    }
    let hooks = AdminHooks::open(root.path()).await;
    let (addr, token) = page_with(root.path(), Arc::new(hooks)).await;
    let (status, body) = get(addr, &token, "/api/conversations").await;
    assert_eq!(status, 200, "{body}");
    let rows = body["conversations"].as_array().expect("a list");
    assert_eq!(rows.len(), 1, "{body}");
    assert_eq!(rows[0]["session"], "sales/web/u1");
    assert_eq!(rows[0]["last_text"], "re: hello");
    assert_eq!(
        rows[0]["windows"],
        serde_json::Value::Null,
        "no windows here"
    );
}
