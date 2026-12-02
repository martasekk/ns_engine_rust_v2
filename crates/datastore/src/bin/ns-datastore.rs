//! `ns-datastore`: the importer of one company's public datastore.
//!
//! ```text
//! ns-datastore init                      --tenant <id> --config <file>
//! ns-datastore sync [--full | --compare] [--force] --tenant <id> --config <file>
//! ns-datastore sync-info --dir <folder>  --tenant <id> --config <file>
//! ns-datastore status                    --tenant <id> --config <file>
//! ns-datastore watch                     --tenant <id> --config <file>
//! ```
//!
//! Exit codes: 0 done, 1 refused or failed, 2 usage. Flags choose only the
//! command and the company; everything else is the `[datastore]` section.
//! Arguments are parsed by hand, as `app/src/cli.rs` does. No key is ever
//! printed: `init` prints the names of the variables it wrote.
//!
//! Every command but `status` writes, and takes the company's writer lock
//! (`<prefix>.datastore.lock` beside the config) before it reads a key or
//! sends a request; a second one exits 1 and says the lock is held. `watch`
//! runs until the process is ended, which is safe at any moment.

use nsdatastore::{
    env_file, lock_path, read_info_dir, DatastoreConfig, DatastoreError, EnvName, Force, Importer,
    MeiliClient, Outcome, PrestaShopSource, RefusalText, ReqwestTransport, Schedule, Secrets,
    ShopSource, SourceConfig, TenantId, UnixSeconds, Watch, WriterLock,
};
use std::fmt::Display;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

/// Read from the environment of the one `init` run, never from `.env`.
const MASTER_KEY_ENV: &str = "NS_MEILI_MASTER_KEY";

const USAGE: &str = "usage: ns-datastore <init | sync [--full | --compare] [--force] | sync-info --dir <folder> | status | watch> --tenant <id> --config <file>";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SyncKind {
    Quick,
    Full,
    Compare,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Command {
    Init,
    Sync(SyncKind, Force),
    SyncInfo(PathBuf),
    Status,
    Watch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Args {
    command: Command,
    tenant: String,
    config: PathBuf,
}

fn usage(why: impl Display) -> String {
    format!("{why}\n{USAGE}")
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut rest = args.iter();
    let name = rest.next().ok_or_else(|| usage("no command given"))?;
    let (mut tenant, mut config, mut dir) = (None, None, None);
    let (mut full, mut compare, mut force) = (false, false, false);
    while let Some(arg) = rest.next() {
        let slot = match arg.as_str() {
            "--tenant" => &mut tenant,
            "--config" => &mut config,
            "--dir" => &mut dir,
            "--full" | "--compare" | "--force" => {
                let flag = match arg.as_str() {
                    "--full" => &mut full,
                    "--compare" => &mut compare,
                    _ => &mut force,
                };
                if *flag {
                    return Err(usage(format!("{arg} given twice")));
                }
                *flag = true;
                continue;
            }
            other => return Err(usage(format!("unknown argument {other:?}"))),
        };
        let value = rest
            .next()
            .ok_or_else(|| usage(format!("{arg} needs a value")))?;
        if slot.replace(value.clone()).is_some() {
            return Err(usage(format!("{arg} given twice")));
        }
    }
    let tenant = tenant.ok_or_else(|| usage("--tenant is required"))?;
    let config = PathBuf::from(config.ok_or_else(|| usage("--config is required"))?);
    let sync_flags = full || compare || force;
    let command = match name.as_str() {
        "init" | "status" | "sync-info" | "watch" if sync_flags => {
            return Err(usage(format!(
                "{name} takes no --full, --compare or --force"
            )))
        }
        "init" | "status" | "sync" | "watch" if dir.is_some() => {
            return Err(usage("--dir belongs to sync-info"))
        }
        "init" => Command::Init,
        "status" => Command::Status,
        "watch" => Command::Watch,
        "sync-info" => Command::SyncInfo(PathBuf::from(
            dir.ok_or_else(|| usage("sync-info needs --dir <folder>"))?,
        )),
        "sync" => {
            let kind = match (full, compare) {
                (true, true) => return Err(usage("--full and --compare exclude each other")),
                (true, false) => SyncKind::Full,
                (false, true) => SyncKind::Compare,
                (false, false) if force => {
                    return Err(usage("--force belongs to --full or --compare"))
                }
                (false, false) => SyncKind::Quick,
            };
            Command::Sync(kind, if force { Force::Yes } else { Force::No })
        }
        other => return Err(usage(format!("unknown command {other:?}"))),
    };
    Ok(Args {
        command,
        tenant,
        config,
    })
}

/// How a command ended, before it becomes an exit code.
enum Ended {
    Done,
    Refused,
}

fn report<T: Display>(outcome: Outcome<T>) -> Ended {
    match outcome {
        Outcome::Done(report) => {
            println!("{report}");
            Ended::Done
        }
        Outcome::Refused(refusal) => {
            eprintln!("refused: {}", RefusalText(refusal));
            Ended::Refused
        }
        Outcome::NotSupported { what } => {
            println!(
                "the source does not support {what}; this shop is kept fresh by sync --compare"
            );
            Ended::Done
        }
    }
}

fn clock() -> Result<UnixSeconds, DatastoreError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| UnixSeconds::new(d.as_secs()))
        .map_err(|_| DatastoreError::Invalid {
            field: "clock",
            reason: "the system clock is before 1970".into(),
        })
}

fn shop(cfg: &DatastoreConfig, secrets: &Secrets) -> Result<Box<dyn ShopSource>, DatastoreError> {
    let key = secrets.key(&cfg.source.key_env()?)?;
    match &cfg.source {
        SourceConfig::PrestaShop(settings) => {
            Ok(Box::new(PrestaShopSource::connect(settings.clone(), key)?))
        }
    }
}

async fn run(args: Args) -> Result<Ended, DatastoreError> {
    let tenant = TenantId::parse(&args.tenant)?;
    let cfg = DatastoreConfig::load(&args.config, &tenant)?;
    let names = cfg.indexes()?;
    // Before any key is read or request sent, so that a second writer is
    // refused for the lock and for nothing else. Held until `run` returns.
    let _lock = match args.command {
        Command::Status => None,
        _ => Some(WriterLock::acquire(&lock_path(
            &args.config,
            &cfg.index_prefix,
        ))?),
    };
    let env_path = env_file(&args.config);
    let secrets = Secrets::from_process(&env_path)?;
    let transport = Arc::new(ReqwestTransport::new(&cfg.url)?);

    if args.command == Command::Init {
        let master = secrets.environment_key(&EnvName::parse("master key", MASTER_KEY_ENV)?)?;
        let client = MeiliClient::new(transport, master);
        let importer = Importer::new(&client, &names, cfg.keep_sold);
        let done = importer
            .init(&env_path, &secrets, &cfg.key_env, &cfg.import_key_env)
            .await?;
        println!("{done}");
        return Ok(Ended::Done);
    }

    let client = MeiliClient::new(transport, secrets.key(&cfg.import_key_env)?);
    let importer = Importer::new(&client, &names, cfg.keep_sold);
    match args.command {
        Command::Init => Ok(Ended::Done),
        Command::Status => {
            println!("{}", importer.status().await?);
            Ok(Ended::Done)
        }
        Command::SyncInfo(dir) => {
            let docs = read_info_dir(&dir, clock()?)?;
            Ok(report(importer.sync_info(&docs).await?))
        }
        Command::Watch => {
            let source = shop(&cfg, &secrets)?;
            println!(
                "watch: {}, quick sync every {}s, comparison every {}s, full sync daily at {:02}:{:02} UTC",
                names.prefix.as_str(),
                cfg.quick_every.as_secs(),
                cfg.compare_every.as_secs(),
                cfg.full_sync_at.minutes() / 60,
                cfg.full_sync_at.minutes() % 60
            );
            let watch = Watch::new(&importer, source.as_ref(), Schedule::from_config(&cfg));
            match watch.run(&clock).await {
                Ok(never) => match never {},
                Err(e) => Err(e),
            }
        }
        Command::Sync(kind, force) => {
            let source = shop(&cfg, &secrets)?;
            let now = clock()?;
            Ok(match kind {
                SyncKind::Quick => report(importer.quick(source.as_ref(), now).await?),
                SyncKind::Compare => report(importer.compare(source.as_ref(), now, force).await?),
                SyncKind::Full => report(importer.full_sync(source.as_ref(), now, force).await?),
            })
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&args) {
        Ok(args) => args,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    };
    match run(args).await {
        Ok(Ended::Done) => ExitCode::SUCCESS,
        Ok(Ended::Refused) => ExitCode::from(1),
        Err(e) => {
            eprintln!("ns-datastore: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn command(s: &str) -> Result<Command, String> {
        parse_args(&args(s)).map(|a| a.command)
    }

    const CO: &str = "--tenant acme --config c.toml";

    #[test]
    fn every_command_parses() {
        assert_eq!(command(&format!("init {CO}")), Ok(Command::Init));
        assert_eq!(command(&format!("status {CO}")), Ok(Command::Status));
        assert_eq!(
            command(&format!("sync {CO}")),
            Ok(Command::Sync(SyncKind::Quick, Force::No))
        );
        assert_eq!(
            command(&format!("sync --full {CO}")),
            Ok(Command::Sync(SyncKind::Full, Force::No))
        );
        assert_eq!(
            command(&format!("sync {CO} --compare --force")),
            Ok(Command::Sync(SyncKind::Compare, Force::Yes))
        );
        assert_eq!(
            command(&format!("sync-info --dir info {CO}")),
            Ok(Command::SyncInfo(PathBuf::from("info")))
        );
        let parsed = parse_args(&args(&format!("status {CO}"))).unwrap();
        assert_eq!(parsed.tenant, "acme");
        assert_eq!(parsed.config, PathBuf::from("c.toml"));
    }

    #[test]
    fn watch_parses_and_takes_no_flags() {
        assert_eq!(command(&format!("watch {CO}")), Ok(Command::Watch));
        for bad in [
            format!("watch --compare {CO}"),
            format!("watch --force {CO}"),
            format!("watch --dir x {CO}"),
        ] {
            let err = parse_args(&args(&bad)).unwrap_err();
            assert!(err.contains("usage:"), "{bad:?}: {err}");
        }
    }

    #[test]
    fn usage_mistakes_are_refused() {
        for bad in [
            String::new(),
            "sync --config c.toml".into(),
            "sync --tenant acme".into(),
            format!("watch --full {CO}"),
            format!("sync --full --compare {CO}"),
            format!("sync --force {CO}"),
            format!("init --force {CO}"),
            format!("sync-info {CO}"),
            format!("status --dir x {CO}"),
            format!("sync --full --full {CO}"),
            format!("sync {CO} --tenant other"),
            format!("sync {CO} --verbose"),
            "sync --tenant".into(),
        ] {
            let err = parse_args(&args(&bad)).unwrap_err();
            assert!(err.contains("usage:"), "{bad:?}: {err}");
        }
    }
}
