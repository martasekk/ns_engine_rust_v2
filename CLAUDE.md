# ns_engine_rust_v2

A multi-tenant conversational engine in one Cargo workspace. The rules come from `docs/rust-guardrails.md`. How this
workspace maps onto them, and what is still being cleaned up, is in `docs/plans/2026-11-30-architecture-cleanup.md`.

## Commands
- Before reporting done: `node scripts/verify.mjs`. Paste its output in your summary.
- Fast loop: `cargo check -p <crate>`, then `cargo test -p <crate>`. Pass `--target-dir` with a folder of your own
  (never `CARGO_TARGET_DIR`) and `-j 8`.
- Format with `cargo fmt -p <crate>`. `cargo fmt --all` fails on this PC (os error 206).

## Crates and allowed dependencies (enforced by `scripts/check-deps.mjs`)
- `core`: domain types and every port trait (`core/src/traits.rs`). No tokio, reqwest, rusqlite, and no other
  workspace crate. serde is allowed, because events are stored as JSON.
- `provenance`: pure logic, depends on `core` only.
- `engine`: the turn loop. Reaches models, stores and channels only through the ports in `core`. It never depends on
  `llm`, `memory-sqlite` or `channel-*`.
- Infrastructure (`identity`, `llm`, `memory-sqlite`, `channel-*`, `pointer`, `components-std`): implements ports and
  never depends on `engine` or `evolution`.
- `testkit` and `app` are never normal dependencies of a library. Use `[dev-dependencies]`.
- `app` is the binary and should only wire things together. It still holds business logic, which Phases 2-5 of the
  cleanup plan move out. Do not add more.
- Versions: read `[workspace.dependencies]` in the root `Cargo.toml`. Check the docs for that exact version before
  using an API.

## Rules
- No `unwrap`, `expect`, `panic!` or `unsafe` outside tests. The lints deny them, except in the 12 crates whose root
  still carries `// shortcut: lint debt`: there the compiler lets new ones through, so the rule is yours to keep.
  `verify` caps those lines and rejects any other allow of these lints outside `tests/`; never add one.
- Business rules and state transitions are methods on domain types. IDs are newtypes. States are enums, not strings or
  bools.
- One error enum per library crate, mapped at crate boundaries. No `Result<_, String>` in new code.
- Ports are `Arc<dyn Trait>` at crate boundaries. Never block inside async code. Never hold a lock across `.await`,
  except a `tokio::Mutex` that serializes one connection, receiver or build, with a comment at the site saying so.
- Ask before adding a dependency, a crate, a public type or a trait. Give a one-line reason.
- Never edit or delete an existing test assertion to make a change pass. If a test looks wrong, stop and say so.
- Touch only the crates named in the task. No unrelated refactors.
- A deliberate shortcut gets a comment: `shortcut: <the limit>, <when to upgrade>`.

## When stuck
- Borrow-checker error: explain the ownership problem and propose options before adding `.clone()` or
  `Arc<Mutex<_>>`.
- Same error after two fix attempts: stop and report.

## Plans
Plans live in `docs/plans/YYYY-MM-DD-<topic>.md`. `docs/plans/README.md` is the index. Read it before starting work,
and update it the same day a step lands.
