//! `ns-app admin-link` and the page's kept token from the outside (one-process plan C3, 3e, Q3):
//! the link it prints carries the token `.env` keeps, minted there when there is none, with a
//! `config.toml` that does not load too; an exported token wins; and the running page accepts it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// How long `ns-app admin` may take to print its link: a debug build starting.
const DEADLINE: Duration = Duration::from_secs(60);

const VAR: &str = "NS_ADMIN_TOKEN";

/// A `config.toml` that does not parse at all.
const BROKEN: &str = "[llm\nprovider = ";

/// `ns-app admin-link` in `dir`, with no token exported unless `exported` gives one: its stdout
/// line, after it exited 0.
fn admin_link(dir: &Path, exported: Option<&str>) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ns-app"));
    command.arg("admin-link").current_dir(dir).env_remove(VAR);
    if let Some(token) = exported {
        command.env(VAR, token);
    }
    let out = command.output().expect("run ns-app admin-link");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    String::from_utf8(out.stdout)
        .expect("UTF-8")
        .trim()
        .to_string()
}

/// The token a link carries.
fn token_of(link: &str) -> String {
    link.split("#token=")
        .nth(1)
        .expect("the link carries a token")
        .to_string()
}

/// The token `dir/.env` keeps.
fn kept(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(".env")).ok()?;
    text.lines().find_map(|line| {
        let value = line.strip_prefix(&format!("{VAR}="))?;
        Some(value.trim_matches('"').to_string())
    })
}

/// A running `ns-app admin`, killed when dropped.
struct Page(Child);

impl Drop for Page {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts `ns-app admin 127.0.0.1:0` in `dir` with no token exported: the page, and its link: the
/// address it printed, with the token it keeps in `dir/.env`. (C4, 3e: the page prints its token
/// only to a terminal, and this output is a pipe.)
fn start_page(dir: &Path) -> (Page, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ns-app"))
        .args(["admin", "127.0.0.1:0"])
        .current_dir(dir)
        .env_remove(VAR)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("run ns-app admin");
    let out = child.stdout.take().expect("piped stdout");
    let page = Page(child);
    let (tx, lines) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    loop {
        let line = lines
            .recv_timeout(DEADLINE)
            .expect("ns-app admin printed its link in time");
        if let Some(address) = line.strip_prefix("Settings: ") {
            let token = kept(dir).expect("the page keeps its token in .env");
            return (page, format!("{}#token={token}", address.trim()));
        }
    }
}

/// `GET /api/state` on the page at `link`'s address with `token` as the bearer header: the
/// status line.
fn get_state(link: &str, token: &str) -> String {
    let address = link
        .strip_prefix("http://")
        .and_then(|rest| rest.split('/').next())
        .expect("host:port");
    let mut stream = TcpStream::connect(address).expect("the page answers");
    stream.set_read_timeout(Some(DEADLINE)).expect("deadline");
    let request = format!(
        "GET /api/state HTTP/1.1\r\nHost: page\r\nAuthorization: Bearer {token}\r\n\
         Connection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).expect("send");
    let mut answer = String::new();
    let _ = stream.read_to_string(&mut answer);
    answer.lines().next().unwrap_or_default().to_string()
}

/// With a `config.toml` that does not parse and no token anywhere, `admin-link` mints one into
/// `.env` and prints the fallback address with it.
#[test]
fn admin_link_with_a_broken_config_mints_the_token() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), BROKEN).unwrap();
    let link = admin_link(dir.path(), None);
    let token = kept(dir.path()).expect("the token is kept in .env");
    assert_eq!(link, format!("http://127.0.0.1:7777/#token={token}"));
    assert_eq!(token.len(), 64, "{token}");
}

/// Two runs over the same folder print the same link.
#[test]
fn admin_link_prints_the_same_link_each_time() {
    let dir = tempfile::tempdir().unwrap();
    let first = admin_link(dir.path(), None);
    assert_eq!(admin_link(dir.path(), None), first);
}

/// The address is `[admin] listen`, read even when the rest of the file does not load.
#[test]
fn admin_link_uses_admin_listen() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("config.toml"),
        "[admin]\nlisten = \"127.0.0.1:7801\"\n[llm]\nprovider = 5\n",
    )
    .unwrap();
    let link = admin_link(dir.path(), None);
    assert!(link.starts_with("http://127.0.0.1:7801/#token="), "{link}");
}

/// An exported `NS_ADMIN_TOKEN` wins over the one `.env` keeps.
#[test]
fn an_exported_token_wins_in_admin_link() {
    let dir = tempfile::tempdir().unwrap();
    let from_file = token_of(&admin_link(dir.path(), None));
    let link = admin_link(dir.path(), Some("an-exported-token"));
    assert_eq!(token_of(&link), "an-exported-token");
    assert_eq!(kept(dir.path()), Some(from_file), "the file is left alone");
}

/// The token `admin-link` printed is the one the running page prints and accepts, with a
/// `config.toml` that does not load; the page refuses a call without it.
#[test]
fn the_page_accepts_the_token_admin_link_prints() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), BROKEN).unwrap();
    let token = token_of(&admin_link(dir.path(), None));
    let (_page, link) = start_page(dir.path());
    assert_eq!(token_of(&link), token);
    assert_eq!(get_state(&link, &token), "HTTP/1.1 200 OK");
    assert_eq!(
        get_state(&link, "not-the-token"),
        "HTTP/1.1 401 Unauthorized"
    );
}
