//! `ns-app eval-recall` from the outside: the subcommand is dispatched, and a
//! flag it does not have yet is refused before anything runs.
//!
//! The full 60-question run is not a test here: the plan (section 6, "Not
//! scheduled") keeps the free arms out of `cargo test`. The mechanism is
//! proven in `app/src/recall_eval.rs` on a three-question fixture, and the
//! ledger's round trip and comparison there too.

use std::process::Command;

#[test]
fn eval_recall_refuses_a_flag_it_does_not_have_yet() {
    let dir = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ns-app"))
        .args(["eval-recall", "--live"])
        .current_dir(dir.path())
        .output()
        .expect("run ns-app");
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage: ns-app eval-recall"));
    // Refused before any run: nothing was written where it was started.
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
}
