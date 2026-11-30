//! One writer per company, across processes: while this test process holds
//! a company's lock, the binary refuses to write for that company, and it
//! says why. Nothing is sent anywhere: the lock is taken before any key is
//! read, and no key is set.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use nsdatastore::{lock_path, IndexUid, WriterLock};
use std::path::Path;
use std::process::{Command, Output};

const CONFIG: &str = r#"
[datastore]
url = "http://127.0.0.1:9"
import_key_env = "NSDS_LOCKTEST_IMPORT"
key_env = "NSDS_LOCKTEST_SEARCH"

[datastore.source]
kind = "prestashop"
url = "https://www.shop.example"
key_env = "NSDS_LOCKTEST_SHOP"
currency = "CZK"
page_url = "https://www.shop.example"
"#;

fn binary(args: &[&str], config: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ns-datastore"))
        .args(args)
        .args(["--tenant", "acme", "--config"])
        .arg(config)
        .env_remove("NSDS_LOCKTEST_IMPORT")
        .env_remove("NSDS_LOCKTEST_SEARCH")
        .env_remove("NSDS_LOCKTEST_SHOP")
        .env_remove("NS_MEILI_MASTER_KEY")
        .output()
        .unwrap()
}

#[test]
fn a_second_process_is_refused_by_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.toml");
    std::fs::write(&config, CONFIG).unwrap();
    let path = lock_path(&config, &IndexUid::parse("acme").unwrap());
    assert_eq!(path, dir.path().join("acme.datastore.lock"));

    let held = WriterLock::acquire(&path).unwrap();
    for command in [
        &["sync"][..],
        &["sync", "--full"],
        &["sync", "--compare"],
        &["watch"],
        &["init"],
        &["sync-info", "--dir", "info"],
    ] {
        let out = binary(command, &config);
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{command:?}: {stderr}");
        assert!(stderr.contains("the lock is held"), "{command:?}: {stderr}");
    }

    // `status` only reads, and takes no lock: it gets as far as the key.
    let out = binary(&["status"], &config);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("the lock is held"), "{stderr}");
    assert!(stderr.contains("NSDS_LOCKTEST_IMPORT"), "{stderr}");

    // Released, the same run gets past the lock and stops at the missing key.
    drop(held);
    let out = binary(&["sync"], &config);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(!stderr.contains("the lock is held"), "{stderr}");
    assert!(stderr.contains("NSDS_LOCKTEST_IMPORT"), "{stderr}");
}
