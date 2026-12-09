# Architecture cleanup: bring ns_engine_rust_v2 under the guardrails

**Date:** 2026-11-30. **State:** researched and drafted on 30 Nov, then reviewed by a second agent the same day (verdict
"approve with changes"; 3 must-fix and 8 should-fix items, all applied). **Approved by the owner on 30 Nov** with
every recommendation taken: Q1 no new tools, Q2 the two eval branches land first, Q3 D1-D7 as written, Q4 Phase 0
starts. **Phase 0 is done and merged into main on 30 Nov (`d6a8bc1`)**; Phases 1-8 are not started. **Base:** `main` at `3d98b64`. **Rules:** `docs/rust-guardrails.md` (the owner's guide, adopted 30 Nov) and
`~/.claude/CLAUDE.md`. **Replaces:** `archive/2026-11-24-rules-rebuild.md`, which was audited at `ab2c3c6`, never started, and
written against rules that were removed on 25 Nov. Step 0.8 moves it to `archive/`. Its findings that still hold on
today's main are carried into section 1.4; the rest are dropped.

How to read it:
- **Section 2 (Phase 0, the harness) can be approved on its own.** It needs no architecture decision, and its scope is
  root config, scripts, docs, formatting, one enum and one test helper.
- Sections 3 and 4 hold the decisions and the roadmap.
- Each later phase gets its own file-level plan before any code: signatures, new public items, tests and dependency
  changes. The owner approves each one, as the guide's workflow loop requires.

Out of scope:
- new features;
- behaviour changes other than those a step names;
- the flow-engine merge (`MERGE_INSTRUCTIONS.txt`);
- work on the four unmerged branches.

## 1. Current state (research, 30 Nov)

**How it was checked.**
- `cargo metadata` and `cargo tree --offline`, and Grep.
- `cargo fmt -p <crate> -- --check` for each crate.
- One `cargo clippy --workspace --all-targets` run with `-W clippy::unwrap_used -W clippy::expect_used -W clippy::panic
  -W unsafe_code`, in its own `--target-dir`.
- One default-lint clippy run and one `cargo test --workspace` run, recorded in 1.3.
- Two read-only agents mapped the layers and audited `app`. They read signatures and doc comments, not every function
  body.
- A row marked *presence* was checked only by finding the symbol or line, not by reading the code.

### 1.1 Crates mapped onto the guide's layers

Lines are `src/` only.

| Crate | src lines | Layer today | Normal workspace deps |
|---|---:|---|---|
| core | 5,577 | domain **and** every port trait | none |
| provenance | 382 | pure logic | core |
| engine | 9,326 | application (the turn loop), plus in-memory adapters and scripted doubles | core, provenance |
| evolution | 9,382 | application **with infrastructure mixed in** | core, engine, **llm**, **reqwest**, **tempfile**, toml |
| identity | 1,132 | infrastructure (JWT, HMAC) | core |
| llm | 4,558 | infrastructure (OpenRouter over reqwest) | core |
| memory-sqlite | 3,441 | infrastructure (rusqlite), all in one `lib.rs` | core |
| channel-hub | 699 | shared channel plumbing (multiplexing over tokio) | core |
| channel-cli | 150 | infrastructure, a `Channel` adapter | core |
| channel-tcp | 498 | infrastructure, a `Channel` adapter | core, hub, identity |
| channel-http | 2,727 | infrastructure, a `Channel` adapter plus webhook protocol logic | core, hub, identity |
| pointer | 5,129 | infrastructure (desktop automation, its own wire protocol, 2 bins) | none |
| components-std | 1,980 | infrastructure tools | core, pointer |
| testkit | 8,208 | test and eval support | core, engine, evolution |
| app | 17,201 | the binary, but only about a fifth of it is wiring (1.2) | every crate except provenance, **including testkit** |

Notes on core and the ports:
- The port traits are all in `core/src/traits.rs`: `Tool`, `Guard`, `Emitter`, `Summarizer`, `Channel`,
  `TextEncoder`, `MemoryStore` and `Consolidator`.
- Core has serde on 10 files.
- Core reads the wall clock once, at `time.rs:38`, and documents why.

Port dispatch:
- Ports are dispatched mostly as `Arc<dyn>` or `Box<dyn>`. Counts of dyn uses in src: core 28, engine 20, evolution 20,
  app 30.
- There are a few generics, such as `WithDesktop<C: Channel>`.
- Nothing records the choice.

Clock:
- There is no clock port. The engine takes a `Box<dyn Fn() -> Timestamp>` (`engine/src/turn/mod.rs:59`).
- Evolution, identity and app's registry read `SystemTime` or `Instant` directly.

### 1.2 What `app` holds (estimates from a skim, not measured)

| Module(s) | Lines | What it is | Target |
|---|---:|---|---|
| `main`, `serve`, `factory`, `clients`, `models`, `cli` parsing | ~2,900 | Wiring. `factory` also builds the evolution pass (`build_pass`, `:843`) and reads the WhatsApp env vars (`:255`, `:305`). | stays in app |
| `config`, `tenant`, `admin/schema`, the rules in `admin/secrets` | ~5,000 | The config model and its validation (validators return `Result<_, String>`), the tenant overlay and private-path policy, the field schema, and the rules for exporting secrets | `ns-settings` (Phase 4) |
| `registry/*` | ~1,400 | Per-company lifecycle, failure and backoff, and stats. Already behind three traits. Reads `Instant::now` in `failure.rs` and `stats.rs`. | `ns-registry` (Phase 5) |
| `admin/mod`, `admin/flows`, `admin/document`, `admin/library`, `flowlib` | ~3,400 | A hand-rolled HTTP admin app on a raw `TcpListener`, plus file-backed stores (`toml_edit`, temp file then rename) | `ns-admin` (Phase 5); `admin/document` and the part of `flowlib` that `bots` needs go to `ns-settings` instead (`2026-12-09-one-process.md` steps A2-A3, 9 Dec) |
| `eval`, `grade`, the report renderers in `budget` and `cli` | ~3,800 | Eval and grading tooling. The only users of `ns-testkit`. Pulls `tempfile` into the release binary. | `ns-eval` binary (Phase 2) |

Where app reads the environment outside tests:
- `std::env::var` at `config.rs:494, 593, 657, 1033`, `factory.rs:255, 305` and `clients.rs:135`;
- `std::env::var_os` at `admin/secrets.rs:124, 269`.

Pointer's two bins also read env at 4 sites, which is allowed: they are binaries.

Duplication:
- Three copies of the temp-file-then-rename write: `admin/document.rs:166-176`, `admin/secrets.rs:179-183` and
  `evolution/src/files.rs:14`.
- Several copies of "read a token from env, trim it, empty means unset": `config.rs:494, 657, 1033`, `factory.rs:255,
  305` and `clients.rs:135`.
- The config text is parsed twice (`config.rs:1683` and `:1710`).

### 1.3 Gate baseline on `main` at `3d98b64`

| Gate | Today |
|---|---|
| `cargo fmt -p <crate> -- --check` | **Red** in 7 crates: core, engine, memory-sqlite, llm, provenance, pointer, components-std. `cargo fmt --all` cannot run on this PC (os error 206). |
| `cargo clippy --workspace --all-targets -- -D warnings` | **Red** on `clippy::large_enum_variant` for `EventKind` (`core/src/event.rs:15`, at least 336 bytes). With that lint allowed and `--keep-going`, two more findings, both mechanical: `clippy::single_element_loop` at `engine/tests/turn_loop.rs:3866` and `clippy::single_match` at `app/src/budget.rs:101`. Step 0.2 fixes all three. |
| `cargo test --workspace` | **Green**: 47 test binaries, 1,038 passed, 1 ignored (run 30 Nov on `3d98b64`) |
| `unwrap`, `expect` or `panic` in library and binary targets | About 135 in all: engine 42, pointer 29, testkit 19, app 18, core 6, llm 6, components-std 4, channel-http 4, evolution 4, hub 1, identity 1, tcp 1. The `#[cfg(test)]` modules hold many more, which the clippy.toml settings in 0.4 cover. |
| `unwrap`, `expect` or `panic` in other targets | `panic!` 18 times in 7 `tests/` files, and in `#[cfg(test)]` modules of crates that have none in non-test code (`provenance/src/classify.rs:173, 195`, `memory-sqlite/src/lib.rs:3402, 3410`); `.unwrap()` in the example `pointer/examples/protocol_samples.rs:7` |
| `unsafe` | 2 blocks, both in the test helper `block_on` (`identity/src/resolvers.rs:96, 99`, under `#[cfg(test)]` at `:81`) |
| Stub lints (`todo`, `unimplemented`, `dbg_macro`) | On, workspace-wide. Every member has `[lints] workspace = true`. |
| Tools | `just`, `cargo-deny`, `cargo-nextest`, `rg` and Kani are not installed. Kani needs Linux, and there is no WSL here. Toolchain: stable rustc 1.98.1, no `rust-toolchain` file. |

### 1.4 Findings carried over from the rules-rebuild audit

| Was | Finding on today's main | Checked | Phase |
|---|---|---|---|
| F2, F19 | SQLite calls run on the async workers behind `conn.lock()` (25 sites, no `spawn_blocking`). Writes with several statements have no transaction. | presence | 7 |
| F3 | `memory-sqlite/src/lib.rs` is one 3,441-line file | measured | 7 |
| F4, F5 | `run_turn` is about 715 lines (`engine/src/turn/run.rs:21-735`). `fold()` is called from five places and has never been measured. | presence | 7 |
| F6 | `ActionSpec.residual_policy` is a `HashMap` (`core/src/action.rs:77`), so its order leaks | presence | 7 |
| F7, F9, F10, F13, F14 | Long functions: the tools in pointer's `mcp.rs` as one match, `run_report` (`evolution/src/pass.rs:742`), `run_builtin` (`engine/src/turn/builtins.rs:203`), `emit` (`llm/src/emitter.rs:279`), `build_engine` and `build_pass` (`app/src/factory.rs:409`, `:843`) | presence | 7 |
| F8 | No property tests anywhere | measured | 6 |
| F12 | Full sorts where a selection would do (`memory-sqlite/src/lib.rs:861, 934, 1534, 2629`) | presence | 7 |
| F20 | `Vec::remove(0)` in loops (`engine/src/turn/memory.rs:118`, `core/src/budget.rs:256`; the one at `:363` went with `fit_reply` in 0.9) | presence | 7 |
| F21 | Unbounded channels (`channel-hub/src/hub.rs:64`, `app/src/registry/mod.rs:397`, `:635`) | presence | 7 |
| F15 | `tokio::Mutex` held across `.await` to serialize one connection, receiver or build (8 sites at `ab2c3c6`) | not rechecked | D4 |
| F22 | `std::fs` inside async code (43 uses in `admin/mod.rs`, 9 in `tenant.rs`) | presence | 5 |
| T1 | Turn-loop critique, 6 Dec: a failed store write is handled three ways (`flush` prints, the end-of-turn append fails the turn, the summary path returns `Err` for the dispatcher to print), and all of it is `eprintln!` with no session or turn (about 49 sites). There is no `tracing` dependency. | presence | 7 (new dep: owner) |
| T2 | A due rolling summary blocks the next turn with no timeout, and holds neither the tenant nor the shard permit (`dispatch.rs:619-626`, `turn/memory.rs:161`) | presence | 7 |
| T3 | `EngineError::Channel(String)` is never returned by `run_turn_full`; the dispatcher uses it for a `recv` error, a `send_reply` error and a session task's `JoinError`, flattened to text (`turn/mod.rs:73-84`, `dispatch.rs:409, 487, 667`) | presence | 7 |
| T4 | Where a proposal came from (`TEXT_FALLBACK_PREFIX`, `ANSWERED_IN_EMITTER_PREFIX`) and which kind a `ReplyFlagged` is (`UNADDRESSED_PREFIX`) are string prefixes in free text, matched in five crates (`core/src/event.rs:273-308`). A fix must keep old event JSON byte-identical (the hash chain). | presence | 7 |
| T5 | `ToolCtx.artifacts` hands every tool the whole `MemoryStore` (about 25 methods) where it needs two (`core/src/traits.rs:9-13`); a narrow `ArtifactStore` port would need the owner's yes | presence | 7 (new trait: owner) |
| T6 | `Rejected.proposal_of = EventId(0)` means "no proposal" (`turn/run.rs:469`, `state.rs:752, 811`); a named constant plus an accessor keeps the stored type | presence | 7 |
| T7 | `Emitter::propose` is the required method but nothing in production calls it; the engine calls only `propose_or_answer`, whose default ends the turn on the fallback (`core/src/traits.rs:168-194`) | presence | 7 (port change: owner) |
| T8 | A session task ends on its first turn error and the user gets no reply (`dispatch.rs:650-653`) | presence | 7 |

Dropped:
- F1, replaced by 1.3;
- F11, which Phase 0 removes;
- F16 and F17, not rechecked (the earlier audit found no hand-written lock-free code);
- F18, replaced by Phase 0.

## 2. Phase 0: the harness (approvable on its own)

**Goal.** One command that passes on today's code and fails when a rule is broken. No behaviour change, no new
public item, no new dependency.

**Where.** Task branch `architecture-cleanup`, cut from `main`. Every commit passes the checks that exist at that
point. The steps are in commit order.

| Step | Files | Change | Proof |
|---|---|---|---|
| 0.1 | the 7 fmt-dirty crates | `cargo fmt -p <crate>`. One commit, formatting only. | `cargo fmt -p <crate> -- --check` is green for all 15 packages |
| 0.2 | `crates/core/src/event.rs` and the construction sites of the largest `EventKind` variant | Box that variant's payload. The serialized form does not change, because `Box<T>` serializes as `T`. A grep suggests about 8 to 16 construction sites; if more than about 20 change, stop and ask. | `cargo clippy --workspace --all-targets -- -D warnings` is green. The replay and event-log tests pass unchanged. |
| 0.3 | `crates/identity/src/resolvers.rs` | In the test helper, replace the hand-built waker and `Pin::new_unchecked` with `std::task::Waker::noop()` (stable since 1.85) and `std::pin::pin!` | identity tests pass; 0.4's `unsafe_code = "forbid"` compiles across the workspace |
| 0.4 | new `clippy.toml`; the headers of the `tests/` files; the `lib.rs` or `main.rs` of each crate that still has non-test unwraps (about 12); `pointer/examples/protocol_samples.rs`; root `Cargo.toml` | One commit, so that it is never red in between: (a) `clippy.toml` with `allow-unwrap-in-tests`, `allow-expect-in-tests` and `allow-panic-in-tests` set to `true`, and no `disallowed-methods` yet (Phase 4 adds it); (b) each file under `tests/` gets `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]`; (c) each crate with non-test debt, and the example, gets one line: `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, removed in Phase 1`; (d) `Cargo.toml` gets `[workspace.lints.rust] unsafe_code = "forbid"`, and `unwrap_used`, `expect_used` and `panic` set to `deny` in `[workspace.lints.clippy]` | `cargo clippy --workspace --all-targets -- -D warnings` is green. Removing one `shortcut: lint debt` line makes it red (tried, reverted, recorded in the commit message). |
| 0.5 | new `scripts/check-deps.mjs` | Node script. It runs `cargo tree -p <crate> -e normal --prefix none`, skips the root line, and fails with an instruction in the message. Rules that hold today: (1) core must not depend on tokio, reqwest, rusqlite or any `ns-*`; (2) provenance depends only on ns-core; (3) engine must not depend on ns-llm, ns-memory-sqlite, ns-channel-*, reqwest or rusqlite; (4) no infrastructure crate (identity, llm, memory-sqlite, channel-*, pointer, components-std) depends on ns-engine or ns-evolution; (5) no library crate depends on ns-app or ns-testkit (dev-deps are exempt). The evolution and app rules land with Phases 2 and 3. | Runs green. A scratch edit that adds `tokio` to core makes it fail (reverted, recorded). |
| 0.6 | new `scripts/verify.mjs`, or a `justfile` if the owner installs `just` (Q1) | Runs these in order and stops at the first failure: (1) `cargo fmt -p <each package> -- --check`; (2) `cargo clippy --workspace --all-targets -- -D warnings`; (3) `cargo test --workspace` (this runs doctests too); (4) `node scripts/check-deps.mjs`; (5) the lint-debt ratchet: it fails if the count of `shortcut: lint debt` lines exceeds the `LINT_DEBT_MAX` constant in the script, and each Phase 1 commit lowers that constant; (6) `cargo deny check advisories bans sources`, only if cargo-deny is installed. All cargo steps use `--target-dir target/verify` and `-j 8`. | Its full output is pasted into the Phase 0 report |
| 0.7 | new `CLAUDE.md`, about a page | The guide's AGENTS.md template, adapted: the verify command, the crate rules that `check-deps` enforces today, the rules agents break, the two-attempt cap, and the PC notes (per-package fmt, own target dir). It links to `docs/rust-guardrails.md` and to this plan. It is `CLAUDE.md` rather than `AGENTS.md` because Claude Code loads only `CLAUDE.md`. | Read by the owner |
| 0.8 | `docs/plans/README.md`, `docs/plans/archive/` | `git mv` the rules-rebuild plan and its review into `archive/`. This plan's row replaces theirs. Correct the classifier-router row: JR-1 is merged (`4998925`). | The index matches the files |

**Stop rules.**
- If the default-lint clippy baseline in 1.3 shows more than `large_enum_variant`, Phase 0 fixes those findings only
  if each fix is mechanical and changes no behaviour. Otherwise it stops and asks.
- If `cargo test --workspace` is red on main, Phase 0 stops before 0.6 and reports.

**Not in Phase 0.**
- CI. The repo has none today. `verify.mjs` is what a CI job would call; adding one is a separate decision.
- The ADRs and `docs/architecture.md`. They follow the owner's answers to section 3, as the first commit of Phase 1.

## 3. Decisions (the owner's, per the guide; each becomes an ADR in `docs/decisions/`)

| # | Decision | Recommendation | Why |
|---|---|---|---|
| D1 | Where the ports live | Keep them in `ns-core` and add no `ports` crate | Core already has no I/O and no tokio, so a separate crate would enforce nothing new. The guide says to add a crate only when a boundary needs enforcing. |
| D2 | How ports are dispatched | `Arc<dyn Port>` at port boundaries; generics only inside a crate's hot loops | The code already does this in about 140 places. Mixing the two is what the guide warns against. |
| D3 | serde in the domain crate | **Keep** serde in `ns-core`, as an explicit exception to the guide's domain rule | `Event` is persisted as JSON and replayed. A ban would put a DTO mapping on every event type. This is the guide's own open decision. |
| D4 | `tokio::Mutex` across `.await` | Allowed only to serialize one connection, receiver or per-tenant build, with a one-line comment at the site | Carried over from rules-rebuild Q3. Serializing one resource is what an async mutex is for. |
| D5 | Clock | A public `Clock` trait in `ns-core` with one `now() -> Timestamp` method. The binary passes the system clock in; tests pass a fixed one. It replaces the engine's `Box<dyn Fn() -> Timestamp>` and the direct reads in evolution and the registry. It lands as the first commit of Phase 3. | Code that reads the clock behind a port can be tested |
| D6 | Formal verification ceiling | proptest (rung 2) is the ceiling on this PC. Kani and Verus are skipped. | Kani needs Linux, and there is none here |
| D7 | Two layer exceptions | (a) `channel-hub` counts as infrastructure: it is plumbing that the channel adapters depend on, not a use case. (b) `ns-admin` keeps its file stores as private modules, because they serve only the admin page. | The guide forbids infrastructure depending on application, and `check-deps` cannot enforce half a crate |

Target layer map once Phases 2-5 land. Crates in bold are new and need the owner's approval in their phase plan.

| Layer | Crates |
|---|---|
| domain and ports | core, provenance |
| application | engine, evolution (without llm and reqwest) |
| configuration (9 Dec, `2026-12-09-one-process.md` Q8) | **ns-settings**: the config model, built from infrastructure crates' config types; only `ns-app` and `ns-admin` may depend on it. `ns-registry` dropped 9 Dec |
| infrastructure | memory-sqlite, llm, identity, pointer, components-std, channel-hub, channel-cli, channel-tcp, channel-http |
| http_api | **ns-admin** (D7b) |
| binaries | app (wiring only; it alone reads the environment and passes values into `ns-settings`), **ns-eval** (eval and grading), pointer's two bins |
| test support | testkit (a dev-dependency, or used by `ns-eval` only) |

## 4. Roadmap after Phase 0

**Shape of every phase.**
- Each phase is its own branch, made of small commits that each pass `verify`.
- Each phase gets a file-level plan and the owner's approval first, including every new crate, public type, trait or
  dependency.
- Afterwards, a second agent in a fresh context reviews the diff against that plan, and the owner approves the merge.

| Phase | What | Crates touched | Collides with |
|---|---|---|---|
| 1 | Write the ADRs (D1-D7) and `docs/architecture.md`. Then remove the ~135 `unwrap`, `expect` and `panic` calls in non-test code, one crate per commit. Each commit drops that crate's `#![allow]` line and lowers `LINT_DEBT_MAX`. | one crate per commit | engine, llm, testkit and app wait for the two eval branches (Q2) |
| 2 | `ns-eval` binary. Move `eval.rs`, `grade.rs` and the report renderers out of app. App drops `ns-testkit`, and `tempfile` moves to app's `[dev-dependencies]` (about ten test modules and `tests/e2e.rs` use it). `check-deps` gains "app must not depend on ns-testkit". | app, new `ns-eval` | `retrieval-eval`, `remote-encoder` (both edit app's eval) |
| 3 | Clock port (D5) first. Then evolution without infrastructure. Its LLM and HTTP calls go through ports implemented in llm or wired by app. Its file writes go through one atomic-write helper. `ns-llm`, `reqwest` and `tempfile` leave its normal deps. `check-deps` gains the evolution rule in the same commit. | core, engine, evolution, llm, app (factory) | engine edits collide with the two eval branches |
| 4 | `ns-settings` (file-level plan: `2026-12-09-one-process.md` steps A1-A5, 9 Dec; a configuration layer beside the binary, that plan's Q8). The config model, its validation, the tenant overlay, the field schema and the secret rules move out of app, with typed errors in place of `Result<_, String>` (including the S5 admin functions `make_default`, `a_usable_name` and `to_bot_setting`, marked `shortcut:` 7 Dec). App reads the environment in one function and passes the values in. `clippy.toml` gains `disallowed-methods` for `std::env::var` and `std::env::var_os` in the same commit, with an allow on that one function and on pointer's two bins. | app, new `ns-settings` | `flow-editor-fixes` (`config.example.toml`) |
| 5 | `ns-registry` dropped 9 Dec: the single-company plan removed the registry. `ns-admin` (file-level plan: `2026-12-09-one-process.md` step C1), with its file stores off the async workers (F22). One copy of the atomic write. | app, new `ns-admin` | none known |
| 6 | Property tests (rung 2), before Phase 7 rewrites the code under them. **The owner states or approves each property in plain words first.** Candidates: a budget never goes negative and charges add up; folding an event log twice gives the same state; replay of a stored log reproduces the turn; a flow that validates never names an unknown step; an `ActionSpec` built through its constructor always passes `validate`; the pointer wire codec round-trips. Needs proptest as a workspace dev-dependency (owner's approval). | core, engine, pointer | none |
| 7 | The carried-over findings (1.4): SQLite through one blocking choke point with transactions, split `memory-sqlite/src/lib.rs`, `run_turn` into phases, a sealed `ActionSpec` with an ordered map, long functions into tables or phases, selection instead of sort, `VecDeque`, bounded channels. Each is re-read before its plan is written. | memory-sqlite, engine, core, evolution, llm, pointer, app | re-checked at planning time |
| 8 | Simplify pass: duplication, clones, dead code, unused dependencies. The agent proposes; the owner approves. | any | none |

**`datastore` branch.** It adds a new 16k-line crate and touches no other crate. It is brought under the gates when it
merges:
- it gets `[lints] workspace = true`;
- it gets the `#![allow]` ratchet line if it needs one, and `LINT_DEBT_MAX` goes up by one in that merge, said plainly
  in its report;
- it gets its own `check-deps` rule.

### 4.1 Phase 8, first slice: turn-loop dead code (approved and built 6 Dec)

From a critique of the turn loop on 6 Dec: the `how` skill (`.claude/skills/how/`), three critics (Opus, Fable,
Sonnet). Every item was re-grepped over `crates/` and `app/` before it was listed here. Branch `turn-loop-cleanup`.
One commit per item, each passing `verify`; a `core` field and its `engine` and `app` callers land in one commit.
No behaviour changes, no on-disk format changes, no new public items.

| Item | What goes | Crates | Test assertion removed (needs the owner's yes) |
|---|---|---|---|
| P8.1 | Stale comments that describe the removed second reply model or old states: `core/src/event.rs:68-91` (`ReplyFailed`, `ReplyFlagged`, `ReplyEchoed`), `engine/src/turn/config.rs:37-46, 92-96` (including the non-existent `Capability::Strong`), `turn/reply.rs:40-46, 225-230`, `turn/run.rs:33` (elements are offered now), `core/src/usage.rs:225` and `engine/src/ground.rs:11, 195` (`Replier`, `CloudReplier`, which do not exist), `turn/prompt.rs:51-54, 162` and `run.rs:340-342, 440-443` ("with the knob off") | core, engine | none |
| P8.2 | `offered_answer`: always `true` (`turn/prompt.rs:55, 174, 224`), and `run.rs:444-445` filters on it. `true.then_some(x).flatten()` is `x`, so this is behaviour-identical | engine | none |
| P8.3 | `EngineConfig::reply_regenerate`: written, never read (`turn/config.rs:47, 277`; setters `app/src/factory.rs:603`, `app/src/recall_eval.rs:629, 5524`) | engine, app | `app/src/recall_eval.rs:3760` `assert!(!hybrid.reply_regenerate)` |
| P8.4 | `ReplyContext::do_not_state`, `do_not_repeat` (always empty, never read) and `ReplyContext::usage` / `Draft::usage` (set, never read; the compiler confirms when the reader is gone); inline the one-call `make_ctx` closure and its leftover double block (`turn/reply.rs:98-222`) | core, engine | none (two test constructors in `ground.rs:537-566` lose the two fields) |
| P8.5 | `EngineConfig::activation_weight`, `activation_half_life_days`: the engine never reads them; the store gets the values straight from the app config (`app/src/models.rs:254-256`). Copies in `app/src/factory.rs:613-614` and `testkit/src/eval.rs:1155-1156` go. `app/src/eval.rs:541, 641` read the default half-life through `EngineConfig::default()`: replaced by the app config's own default (`default_activation_half_life_days`, 7.0, the same value) | engine, app, testkit | none |
| P8.6 | `Tier::allows_relevant_facts` (`core/src/router.rs:80`): test-only; the rule it encoded was dropped on 2026-09-14 (`turn/prompt.rs:74-89`) | core | `core/src/router.rs:220` `assert!(!Tier::Chat.allows_relevant_facts())` |
| P8.7 | `app/src/models.rs:249` `.expect("open sqlite store")` becomes a build error, so a bad store path is reported instead of a panic (a Phase 1 item, taken early because it is one site) | app | none |

**State, 6 Dec.** The owner approved all seven items, including the two named assertions. Built on
`turn-loop-cleanup`:
- P8.1 `c0f7554`, P8.2 `c0df14c`, P8.3 `39134db`, P8.4 `d138424`, P8.6 `11450cd`, P8.7 `861ce42`. Each commit was
  checked with `cargo check` or `clippy` and the tests of the crates it touches; `verify` ran once on the branch tip.
- P8.4 also corrected a stale testkit comment (`eval.rs`, the abstention fixture).
- **P8.5 was held, then built:** `1021b7f`.
  - Removing the two engine fields also removed four assertions this table did not list: in
    `app/src/recall_eval.rs`, in `the_eval_engine_matches_the_shipped_defaults` and the hybrid-arm check. They
    compared `EngineConfig`'s activation values with `MemorySection`'s. The owner approved their removal the same day.
  - A third reader the critique missed, `recall_eval.rs::probe`, now reads `MemorySection::default()`, the same 0.5
    and 7.0.
  - `verify` passed on `1021b7f`: 1,688 tests, 65 s.

Kept out of this slice, for the owner:
- `EventKind::Corrected` is read in engine and evolution but written by nothing outside tests. Removing a serde
  variant makes any stored log that holds one unreadable; only the dev store `ns.sqlite` was checked (none there).
- `FlowDef::fast_path`, `FastPathRule`, `reply_template`, `templates`, `follow_up_ms`: nothing in the engine runs
  them; they are in flow files on disk. Whether the fast path is coming is the owner's call.
- `Event.parent` is always `None` but is stored and hashed: reserved, not removable.
- Moving `generate_reply`'s early return above the fact selection saves work per turn but changes what runs: a perf
  change, not dead code.
- The hub's silent reply loss (critic A#1), `CountedChannel` counting undelivered replies, `ShardSlots` and the
  channel passed twice to `Dispatcher`: these go or change in `2026-12-06-single-company.md`, step S4.

## 5. Risks

- **The two eval branches.** `retrieval-eval` and `remote-encoder` edit app, engine and testkit, the same files that
  Phases 1, 2, 3 and 7 cut. Landing or closing them first costs one decision. Rebasing them later costs a
  conflict-heavy rebase for every phase. The fmt commit (0.1) also touches engine and llm; after a rebase, running
  `cargo fmt -p` again resolves it.
- **A ratchet that never closes.** The `#![allow]` lines from 0.4 are debt. `verify` keeps their number from growing,
  but until Phase 1 finishes, the deny lints protect only clean and new crates.
- **Boxing `EventKind`** touches every construction site of the boxed variant. 0.2 caps it at about 20 sites.
- **Estimates.** The app split in 1.2 comes from a skim. Phases 2-5 each re-read their modules before their plan is
  written.

## 6. Questions for the owner

- **Q1 Tools.** Recommended: install nothing, and use `scripts/verify.mjs` with the `cargo tree` check. That check covers
  direct and transitive bans; only cargo-deny's advisory and source checks are lost. The alternative is to install
  `just` and `cargo-deny` and use the guide's own `verify`. `cargo-nextest` is not needed either way.
- **Q2 Branch order.** Recommended: land or close `retrieval-eval` and `remote-encoder` before Phases 1 (for engine,
  llm, testkit and app), 2, 3 and 7. The alternative is to clean up first and rebase them afterwards.
- **Q3 Decisions D1-D7.** Accept all seven as recommended, or name the ones to change. D3 (serde stays in core) is the
  one with real weight.
- **Q4 Go-ahead for Phase 0** on the task branch `architecture-cleanup`, committed step by step, never pushed.

## 7. Step state

| Step | State | Commit | Note |
|---|---|---|---|
| Research | done 30 Nov | | section 1 |
| Plan review | done 30 Nov | | second agent: 3 must-fix, 8 should-fix, all applied |
| Owner approval | done 30 Nov | | all four questions answered with the recommendation |
| 0.1 fmt | done 30 Nov | `589694e` | 11 files, formatting only |
| 0.2 clippy green | done 30 Nov | `f3042b6` | `ModelCall.manifest` boxed (11 sites), plus the two other default-lint findings; tests 1,038 passed |
| 0.3 no unsafe | done 30 Nov | `0e7d692` | `Waker::noop()` and `pin!` |
| 0.4 lint ratchet | done 30 Nov | `320ffb9` | 13 lint-debt lines, each checked as needed; 134 sites for Phase 1 |
| 0.5 check-deps | done 30 Nov | `f44a044` | 5 rules; fails on tokio in core (tried) |
| 0.6 verify | done 30 Nov | `25660d2` | all steps pass in 75 s |
| 0.7 CLAUDE.md, 0.8 index | done 30 Nov | `1e9a9ca` | rules-rebuild and its review archived. The classifier-router row exists only as an uncommitted edit in the main checkout, so it is not on this branch; the stale prompt-caching bullet (the branch is merged, the file is gone) is dropped |
| 0.9 unneeded code | done 30 Nov | `21561c5`, `3f30bcf`, `15c54f9`, review fixes | Added by the owner on 30 Nov. Deleted 9 unused public items (fit_reply and helper, add_plugin and HarnessPlugin, state_summary, lexical_ignores_question, memory_is_silent, Trust::PlatformVerified, run_all_ablating, Row::pass_rate), three now_ms copies, four unused dependencies, docs/flows-gate.sh (in `21561c5`, not `15c54f9` as its message says) and the retired keys in config.example.toml. Kept for the owner: llm ANSWER_INSTRUCTION (its removal removes a test assertion), test-only items, pointer public API (an external daemon uses it). A second-agent review of the branch found no must-fix; its four should-fix items are applied: the ratchet also fails on an unmarked allow, provenance gets the no-runtime rule, two stale doc references, this table |
| Phase 0 merge | done 30 Nov | `d6a8bc1` | merged into main on the owner's yes; the merged tree is identical to the branch that passed verify |
| Phases 1-8 | outlined | | Each gets its own plan and approval. Phases 1 (engine, llm, testkit, app), 2, 3 and 7 waited until `retrieval-eval` and `remote-encoder` landed or closed: both were merged into main on 2 Dec, so nothing blocks them now. |

## Log

- 2026-12-02. **Owner direction: one company per instance.** In the flow-editor session: "keep the whole engine for
  only one company, I will probably rather run multiple instances". Not acted on yet; it needs its own plan and
  approval, because it reverses merged and approved work:
  - the `tenants/` overlays and the shard serving in `app/src/serve.rs` (multi-tenant runtime);
  - the company list and the company page's Settings and Flows sub-tabs (flow-switching FS-1);
  - the company flow folders, `tenants/<id>/flows/` (flow-switching D1);
  - `check_index_prefixes` and the per-company `index_prefix` (public datastore DS-7).

  The likely shape: a company's flows in `flows/` beside `config.toml`, and the editor and test chat on that set.
  Until then the company map (`2026-11-26-flow-editor-fixes.md`, section 8) lives in the company's Flows tab.
