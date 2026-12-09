//! Page plan P4 (3j): under serve the page's views read serve's one store and count the windows
//! its hub holds; while the page serves alone they are a `503`. Temp folders only.

use super::*;
use crate::admin::tests::{chat, get, page_with};

/// Serve's hooks showing a new store under `root`, with a hub, as serve shows them once its bots
/// run.
fn shown(root: &Path) -> (Arc<ServeHooks>, Arc<SqliteStore>, Arc<Hub>) {
    let (hooks, _fixes) = ServeHooks::new();
    let sqlite = Arc::new(SqliteStore::open(&root.join("ns.sqlite")).expect("a store"));
    let hub = Hub::new();
    hooks.show(sqlite.clone(), hub.clone());
    (hooks, sqlite, hub)
}

#[tokio::test]
async fn under_serve_the_page_alone_answers_its_views_503() {
    let root = tempfile::tempdir().expect("tempdir");
    let (hooks, sqlite, _hub) = shown(root.path());
    chat(&sqlite, "sales/web/u1", "hello").await;
    hooks.set(Mode::PageOnly {
        error: "config.toml: a typo".into(),
    });
    let (addr, token) = page_with(root.path(), hooks).await;
    for path in ["/api/conversations", "/api/overview", "/api/customers"] {
        let (status, body) = get(addr, &token, path).await;
        assert_eq!(status, 503, "{path}: {body}");
        assert_eq!(body["error"], PAGE_ONLY, "{path}");
    }
}

#[tokio::test]
async fn under_serve_an_open_window_counts_1() {
    let root = tempfile::tempdir().expect("tempdir");
    let (hooks, sqlite, hub) = shown(root.path());
    let _open = hub.ingress();
    chat(&sqlite, "sales/web/u1", "held").await;
    chat(&sqlite, "sales/web/u2", "left").await;
    let (_window, _replies) = hub.attach(&SessionId("sales/web/u1".into()));
    let (addr, token) = page_with(root.path(), hooks).await;
    let (status, body) = get(addr, &token, "/api/conversations?bot=sales").await;
    assert_eq!(status, 200, "{body}");
    let windows: Vec<(String, u64)> = body["conversations"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|row| {
            (
                row["session"].as_str().unwrap_or("").to_string(),
                row["windows"].as_u64().expect("a count"),
            )
        })
        .collect();
    let mut windows = windows;
    windows.sort();
    assert_eq!(
        windows,
        [
            ("sales/web/u1".to_string(), 1),
            ("sales/web/u2".to_string(), 0)
        ]
    );
}
