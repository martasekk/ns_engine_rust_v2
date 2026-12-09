//! `ns-app serve` and its settings page from the outside (one-process plan C2a, 3d): the page is
//! bound before the config is loaded; a failure a save can fix keeps the page up alone when the
//! operator asked for it (`--keep-up`) and exits as it always did otherwise; a page whose port is
//! taken leaves the bots serving with one line saying so.
//!
//! The test process has no terminal, so a serve started here without a flag is unattended.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// How long a start may take before the test gives up on it: a debug build of serve that builds
/// an engine and opens a store.
const DEADLINE: Duration = Duration::from_secs(60);

/// The variable this file's configs name for the serve token, so no other test's environment is
/// read.
const TOKEN_ENV: &str = "NS_TEST_C2A_SERVE_TOKEN";

/// The line serve prints when the page serves alone.
const PAGE_ONLY: &str = "no bot is started";
/// The line serve prints when it serves the bots without the page.
const NO_PAGE: &str = "the settings page is not available";

/// A config that starts: a local provider (nothing dialled at build), the socket on a port the
/// system picks, the store in the folder, and the page on `admin`.
fn good_config(admin: &str) -> String {
    format!(
        "[admin]\nlisten = {admin:?}\n\
         [llm]\nprovider = \"ollama\"\n\
         [serve]\nlisten = \"127.0.0.1:0\"\ntoken_env = {TOKEN_ENV:?}\n\
         [store]\npath = \"ns.sqlite\"\n\
         [evolution]\nlearned_path = \"learned.toml\"\nledger_path = \"ledger.json\"\n"
    )
}

/// One line of the child's output, and which stream it came on.
enum Line {
    Out(String),
    Err(String),
}

/// A running `ns-app serve`, killed when dropped, with every line it prints read on two threads.
struct Serve {
    child: Child,
    lines: mpsc::Receiver<Line>,
    out: Vec<String>,
    err: Vec<String>,
}

impl Serve {
    fn start(dir: &Path, config: &str, args: &[&str]) -> Serve {
        std::fs::write(dir.join("config.toml"), config).expect("write config.toml");
        let mut child = Command::new(env!("CARGO_BIN_EXE_ns-app"))
            .arg("serve")
            .args(args)
            .current_dir(dir)
            .env(TOKEN_ENV, "a-serve-token")
            .env_remove("NS_TRACE")
            .env_remove("NS_PROVIDER")
            .env_remove("NS_MODEL")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("run ns-app serve");
        let (tx, lines) = mpsc::channel();
        let out = child.stdout.take().expect("piped stdout");
        let err = child.stderr.take().expect("piped stderr");
        let to = tx.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if to.send(Line::Out(line)).is_err() {
                    return;
                }
            }
        });
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if tx.send(Line::Err(line)).is_err() {
                    return;
                }
            }
        });
        Serve {
            child,
            lines,
            out: Vec::new(),
            err: Vec::new(),
        }
    }

    /// Reads lines until both a stdout line containing `on_out` and a stderr line containing
    /// `on_err` have been seen, or the deadline passes. The stdout line found.
    fn wait_for(&mut self, on_out: &str, on_err: &str) -> String {
        let until = Instant::now() + DEADLINE;
        loop {
            let found = self.out.iter().find(|l| l.contains(on_out)).cloned();
            if let Some(found) = found {
                if self.err.iter().any(|l| l.contains(on_err)) {
                    return found;
                }
            }
            let left = until.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(Line::Out(line)) => self.out.push(line),
                Ok(Line::Err(line)) => self.err.push(line),
                Err(_) => panic!(
                    "no {on_out:?} on stdout and {on_err:?} on stderr in time\nstdout: {:?}\n\
                     stderr: {:?}",
                    self.out, self.err
                ),
            }
        }
    }

    /// The page's address, out of the link it printed.
    fn page_address(&mut self) -> String {
        let link = self.wait_for("Settings: http://", PAGE_ONLY);
        let rest = link
            .split("http://")
            .nth(1)
            .expect("the link has an address");
        rest.split('/').next().expect("host:port").to_string()
    }

    fn stderr(&self) -> String {
        self.err.join("\n")
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// `GET /` on the page: its status line.
fn get_page(address: &str) -> String {
    let mut stream = TcpStream::connect(address).expect("the page's port answers");
    stream
        .set_read_timeout(Some(DEADLINE))
        .expect("a read deadline");
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: page\r\nConnection: close\r\n\r\n")
        .expect("send the request");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer.lines().next().unwrap_or_default().to_string()
}

/// Under `--keep-up`, a start that failed in a way a save can fix serves the page alone: the
/// error is printed, the page's port answers, and no bot is served.
fn assert_page_kept_up(config: &str, error: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut serve = Serve::start(dir.path(), config, &["--keep-up"]);
    let address = serve.page_address();
    assert_eq!(get_page(&address), "HTTP/1.1 200 OK", "{}", serve.stderr());
    assert!(serve.stderr().contains(error), "{}", serve.stderr());
    assert!(
        !serve.out.iter().any(|l| l.starts_with("serving ")),
        "a bot was started: {:?}",
        serve.out
    );
    assert!(
        serve.child.try_wait().expect("poll").is_none(),
        "serve is up"
    );
}

/// Waits for an unattended or strict serve to stop, within the deadline. Its status and stderr.
fn wait_exit(mut serve: Serve) -> (Option<i32>, String, Vec<String>) {
    let until = Instant::now() + DEADLINE;
    loop {
        if let Some(status) = serve.child.try_wait().expect("poll") {
            // The readers end with the pipes; take what they read.
            while let Ok(line) = serve.lines.recv_timeout(Duration::from_secs(5)) {
                match line {
                    Line::Out(line) => serve.out.push(line),
                    Line::Err(line) => serve.err.push(line),
                }
            }
            return (status.code(), serve.stderr(), serve.out.clone());
        }
        assert!(
            Instant::now() < until,
            "serve did not stop: {}",
            serve.stderr()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A `config.toml` that does not load, with the page's own key still readable.
const BROKEN: &str = "[admin]\nlisten = \"127.0.0.1:0\"\n[llm]\nprovider = 5\n";

#[test]
fn a_broken_config_with_keep_up_serves_the_page_and_starts_no_bot() {
    assert_page_kept_up(BROKEN, "config.toml:");
}

#[test]
fn a_broken_config_unattended_exits_1_with_today_s_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (code, stderr, out) = wait_exit(Serve::start(dir.path(), BROKEN, &[]));
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.starts_with("config.toml:"), "{stderr}");
    assert!(!stderr.contains(PAGE_ONLY), "{stderr}");
    assert!(!out.iter().any(|l| l.contains("Settings:")), "{out:?}");
}

#[test]
fn a_broken_config_with_strict_exits_1_with_today_s_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (code, stderr, _) = wait_exit(Serve::start(dir.path(), BROKEN, &["--strict"]));
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.starts_with("config.toml:"), "{stderr}");
    assert!(!stderr.contains(PAGE_ONLY), "{stderr}");
}

#[test]
fn a_taken_page_port_with_a_good_config_serves_the_bots_and_says_so_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let holder = std::net::TcpListener::bind("127.0.0.1:0").expect("a port to hold");
    let taken = holder.local_addr().expect("its address").to_string();
    let mut serve = Serve::start(dir.path(), &good_config(&taken), &[]);
    serve.wait_for("serving ", NO_PAGE);
    let said: Vec<&String> = serve.err.iter().filter(|l| l.contains(NO_PAGE)).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(&taken), "{}", said[0]);
    assert!(
        !serve.out.iter().any(|l| l.contains("Settings:")),
        "{:?}",
        serve.out
    );
    drop(holder);
}

#[test]
fn a_bad_shard_slots_value_keeps_the_page_up() {
    let config = format!(
        "{}[engine]\nmax_iterations = 5\nmax_emit_retries = 3\nshard_worker_slots = 0\n",
        good_config("127.0.0.1:0")
    );
    assert_page_kept_up(&config, "shard_worker_slots must be at least 1");
}

#[test]
fn shared_auth_off_loopback_keeps_the_page_up() {
    let config = good_config("127.0.0.1:0").replace(
        "listen = \"127.0.0.1:0\"\ntoken_env",
        "listen = \"0.0.0.0:0\"\ntoken_env",
    );
    assert!(config.contains("0.0.0.0:0"), "{config}");
    assert_page_kept_up(&config, "with [serve] auth = \"shared\"");
}

#[test]
fn a_missing_serve_token_keeps_the_page_up() {
    let config = good_config("127.0.0.1:0").replace(TOKEN_ENV, "NS_TEST_C2A_UNSET_TOKEN");
    assert_page_kept_up(&config, "NS_TEST_C2A_UNSET_TOKEN is not set");
}

/// The token in the link `ns-app admin-link` prints in `dir`: the page's, kept in `dir/.env`.
fn admin_link_token(dir: &Path) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ns-app"))
        .arg("admin-link")
        .current_dir(dir)
        .output()
        .expect("run ns-app admin-link");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("UTF-8")
        .trim()
        .split("#token=")
        .nth(1)
        .expect("the link carries the token")
        .to_string()
}

/// A call to the page with the token its link carries: the status line and the body.
fn post_page(address: &str, token: &str, path: &str, body: &str) -> (String, String) {
    let mut stream = TcpStream::connect(address).expect("the page's port answers");
    stream
        .set_read_timeout(Some(DEADLINE))
        .expect("a read deadline");
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: page\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(request.as_bytes())
        .expect("send the request");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    (
        head.lines().next().unwrap_or_default().to_string(),
        body.to_string(),
    )
}

/// One-process plan C2b (3d): serving the page alone after a start a save can fix, a save through
/// the page that fixes it starts the bots, without a restart.
#[test]
fn a_fixing_save_with_the_page_alone_starts_the_bots() {
    let config = good_config("127.0.0.1:0").replace(
        "listen = \"127.0.0.1:0\"\ntoken_env",
        "listen = \"0.0.0.0:0\"\ntoken_env",
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let mut serve = Serve::start(dir.path(), &config, &["--keep-up"]);
    let address = serve.page_address();
    // C4 (3e): the page prints its token only to a terminal, and this output is a pipe, so the
    // token is the one `ns-app admin-link` prints for the folder.
    let token = admin_link_token(dir.path());
    assert!(
        !serve.out.iter().any(|l| l.starts_with("serving ")),
        "a bot was started before the fix: {:?}",
        serve.out
    );

    let (status, body) = post_page(
        &address,
        &token,
        "/api/settings",
        r#"{"values":{"serve.listen":"127.0.0.1:0"}}"#,
    );
    assert_eq!(status, "HTTP/1.1 200 OK", "{body}\n{}", serve.stderr());
    assert!(
        body.contains(r#""applied":{"bots":[{"bot":"local","outcome":"applied"}]"#)
            || body.contains(r#""kind":"starting""#),
        "the start is the answer, or still under way: {body}"
    );
    serve.wait_for("serving ", "");
    assert!(
        serve.child.try_wait().expect("poll").is_none(),
        "serve is up: {}",
        serve.stderr()
    );
}

/// Review S11: serving the page alone after a config that does not load, the same fix made in
/// `config.toml` by hand starts the bots, with no save through the page and no restart.
#[test]
fn a_hand_fix_with_the_page_alone_starts_the_bots() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut serve = Serve::start(dir.path(), BROKEN, &["--keep-up"]);
    serve.page_address();
    assert!(
        !serve.out.iter().any(|l| l.starts_with("serving ")),
        "a bot was started before the fix: {:?}",
        serve.out
    );

    std::fs::write(dir.path().join("config.toml"), good_config("127.0.0.1:0"))
        .expect("fix config.toml by hand");
    serve.wait_for("serving ", "");
    assert!(
        serve.child.try_wait().expect("poll").is_none(),
        "serve is up: {}",
        serve.stderr()
    );
}
