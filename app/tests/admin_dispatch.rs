//! `ns-app admin` from the outside: it is dispatched before `config.toml` is
//! parsed, so a config that does not load cannot lock the operator out of the
//! page that fixes it (one-process plan, S0).

use std::process::Command;

#[test]
fn admin_is_reached_when_config_toml_does_not_parse() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[llm\nprovider = ").unwrap();
    // An address the page refuses, so the process answers and stops: the
    // refusal is the page's own, which proves the dispatch was reached.
    let out = Command::new(env!("CARGO_BIN_EXE_ns-app"))
        .args(["admin", "not-an-address"])
        .current_dir(dir.path())
        .output()
        .expect("run ns-app");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("is not a host:port"), "{stderr}");
    assert!(!stderr.contains("config.toml:"), "{stderr}");
}

#[test]
fn a_broken_config_toml_still_stops_every_other_command() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("config.toml"), "[llm\nprovider = ").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ns-app"))
        .arg("serve")
        .current_dir(dir.path())
        .output()
        .expect("run ns-app");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("config.toml:"), "{stderr}");
}
