# AI-assisted Rust development: workflow and guardrails

24 Nov 2026, Martin. Adopted for this repo on 30 Nov 2026 as the rules for the architecture cleanup and all later work
(`docs/plans/2026-11-30-architecture-cleanup.md` maps them onto this workspace). Copied verbatim from the owner's
document, tables flattened to markdown.

## Summary

Humans decide architecture and domain rules; an agent researches, plans, implements and fixes in small increments that
tooling verifies. A green build proves types and ownership, not design: it does not catch wrong boundaries, needless
dependencies, clone-heavy code or weak tests. So every rule that matters is backed by a command, not only by a sentence
in a prompt.

Three things carry most of the weight:

1. A plan a human approves before any code is written.
2. Crate boundaries that CI checks.
3. One verify command that the agent, humans and CI all run.

## Workflow loop

Each task runs five phases. Start a fresh agent context per phase and pass the previous phase's output as a file, so
the agent reads the relevant crates and not the whole workspace.

| Phase | Lead | Output | Gate |
|---|---|---|---|
| Research | Agent | Affected crates and types, existing patterns to copy, risks | Human confirms scope |
| Plan | Agent drafts, human owns | File-level plan: signatures, new public items, tests, dependency changes | Human approves before any code |
| Implement | Agent | Small diff with tests | `cargo check` and tests for the touched crates |
| Verify | CI, then human | Full `just verify` run; review by a second agent that did not write the code | Human reads the test diff first; no weakened assertions |
| Simplify | Agent proposes | Removed duplication, clones, abstractions, dependencies | Human approves |

Architecture is decided in the plan. A wrong boundary costs one comment there and a refactor after implementation. If a
plan takes more than ten minutes to review, split the task.

## Workspace layout and dependency rules

One Cargo workspace, a crate per layer, dependencies pointing toward domain. The binaries are the only place that
constructs infrastructure and hands it to application as port implementations.

Arrows point from a crate to what it depends on. The binaries depend on every crate; `http_api` and `infrastructure`
also use domain types directly.

| Crate | Holds | May depend on | Must not depend on |
|---|---|---|---|
| domain | Entities, value objects, state transitions, domain errors | Nothing in the workspace | tokio, axum, sqlx, reqwest, serde |
| ports | Traits for repositories, messaging, external services | domain | Any implementation crate |
| application | Use cases: load, authorize, call domain, save | domain, ports | infrastructure, axum, sqlx |
| infrastructure | SQL, HTTP clients, queues; implements ports | domain, ports | application, http_api |
| http_api | Handlers, DTOs, routing | application, domain | infrastructure, sqlx |
| server, worker, cli | Configuration and wiring | All crates | Business logic of any kind |

Start with these six. Add a crate when a boundary needs enforcing, not for tidiness.

## Enforce it with commands

A rule in AGENTS.md is advice; a failing command is a gate. Every rule below fails `just verify`.

**Lints.** In the root `Cargo.toml`, with `lints.workspace = true` in each crate:

```toml
[workspace.lints.rust]
unsafe_code = "forbid"
# only if you use Kani; keep both keys in this one table
unexpected_cfgs = { level = "warn", check-cfg = ['cfg(kani)'] }

[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
dbg_macro = "deny"
todo = "deny"
```

In `clippy.toml`, allow unwraps in tests and add project bans. Write each reason as an instruction, because the agent
reads the error and acts on it:

```toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
disallowed-methods = [
  { path = "std::env::var", reason = "read configuration through the Config struct in the server crate" },
]
```

Two exceptions, both found by running this. `allow-unwrap-in-tests` covers `#[test]` functions and `#[cfg(test)]`
modules only, so every file under `tests/` needs `#![allow(clippy::unwrap_used, clippy::expect_used)]` at the top for
its helper functions. And the one function that should read the environment, `Config::from_env` in server, needs
`#[allow(clippy::disallowed_methods)]`.

**Dependency bans.** In `deny.toml`, a banned crate is allowed only as a direct dependency of its wrappers (cargo-deny
bans):

```toml
[bans]
deny = [
  { name = "sqlx", wrappers = ["infrastructure"] },
  { name = "reqwest", wrappers = ["infrastructure"] },
  { name = "axum", wrappers = ["http_api", "server"] },
]
```

**Direction check.** Wrappers cover direct dependencies only, so `scripts/check-deps.sh` checks the transitive graph:

```sh
#!/usr/bin/env sh
set -eu
check() { # crate, forbidden crates
  if cargo tree -p "$1" -e normal --prefix none | grep -qE "^($2) "; then
    echo "$1 must not depend on: $2. Move the code to infrastructure or http_api." >&2
    exit 1
  fi
}
check domain 'tokio|axum|sqlx|reqwest|serde'
check application 'infrastructure|http_api|axum|sqlx|reqwest'
```

**One command.** The agent, humans and CI all run the same justfile recipe:

```just
verify:
    cargo fmt --all -- --check
    cargo clippy --workspace --all-targets --all-features -- -D warnings
    cargo nextest run --workspace --all-features
    cargo test --workspace --doc
    cargo deny check advisories bans sources
    ./scripts/check-deps.sh
```

The separate doctest line is needed because nextest does not run doctests.

A bare `cargo deny check` also runs the licence check, which rejects every crate until `deny.toml` has a `[licenses]`
allow list. Add that list, then drop the three arguments.

Cap retries: after two failed `just verify` runs on the same error, the agent stops and reports instead of trying a
third fix.

## AGENTS.md template

Keep the root file to about a page: commands, dependency rules, and the rules the agent breaks unless told. Everything
else goes in `docs/` or a per-crate AGENTS.md and is linked, so the agent loads it only when it works there. Delete any
line the tooling already enforces or the agent already follows.

```markdown
# AGENTS.md

## Commands
- Before reporting done: `just verify`. Paste its output in your summary.
- Fast loop: `cargo check -p <crate>`, then `cargo nextest run -p <crate>`.

## Crates and allowed dependencies
- domain: no workspace deps. No tokio, axum, sqlx, reqwest, serde.
- ports: domain only. Traits, no implementations.
- application: domain, ports. Never infrastructure.
- infrastructure: domain, ports. Only crate that uses sqlx and reqwest.
- http_api: application, domain. Only crate that uses axum.
- server, worker, cli: wiring only, no business logic.
- Versions: read [workspace.dependencies] in the root Cargo.toml.
  Do not guess an API; check `cargo doc` for the pinned version.

## Rules
- Business rules and state transitions are methods on domain types.
- IDs are newtypes (UserId, OrderId). States are enums, not strings or bools.
- One error enum per crate; map errors at crate boundaries.
- Ask before adding a dependency, a public type or a trait. Give one line of reason.
- Never edit or delete an existing test assertion to make a change pass.
  If a test looks wrong, stop and say so.
- Touch only the crates named in the task. No unrelated refactors.

## When stuck
- Borrow-checker error: explain the ownership problem and propose options
  before adding .clone() or Arc<Mutex<_>>.
- Same error after two fix attempts: stop and report.

## Where to read more
- docs/architecture.md: how a request flows through the crates
- docs/decisions/: one ADR per structural decision
- crates/<name>/AGENTS.md: rules that apply only inside that crate
```

## Feature brief template

A brief states behaviour, the approved design, every crate that may change, the tests, and what the summary must
contain. The scope and the design must name the same crates.

```text
Feature: approve an invoice.

Behaviour
- A Submitted invoice can be approved by a user with the Approver role.
- Approving an Approved invoice returns InvoiceError::AlreadyApproved.
- A user without the role gets AppError::Forbidden.

Design (approved)
- domain: add Invoice::approve(&mut self, by: UserId) -> Result<(), InvoiceError>.
  This is the only public API change in domain.
- application: add the ApproveInvoice use case: load, authorize, approve, save.
- ports: reuse InvoiceRepository. Do not add a repository per use case.
- http_api: POST /invoices/{id}/approve returning Result<impl IntoResponse, AppError>.

Scope
- Crates: domain, application, http_api.
- ports and infrastructure only if find/save are not enough. Say so before changing them.
- No new dependencies. If the schema lacks an approval field, stop and ask.

Tests
- domain unit tests: approve from every state.
- http_api integration tests: approved, already approved, forbidden, not found.

Done when
- `just verify` passes and its output is in the summary.
- The summary lists: files changed, public items added, every clone or Arc added
  and why, anything skipped.
```

Then have a second agent, in a fresh context, review the diff against the brief. Ask it to report only gaps in
correctness or stated requirements; a reviewer asked for findings always produces some.

## Who decides what

The agent writes the implementation; a human approves boundaries, interfaces, invariants and the tests that define
done.

| Decision | Owner | Agent's part |
|---|---|---|
| Crate and module boundaries | Human | Proposes them in the plan |
| Domain invariants and state machines | Human | Implements them and adds unit tests |
| New public type, trait or dependency | Human approves each one | Gives a one-line reason |
| Ownership and concurrency model: generic or `Arc<dyn>` ports, shared state | Human, once, in an ADR | Follows the ADR; stops before adding `Arc<Mutex<_>>` |
| Acceptance tests | Human writes or approves them before implementation | Makes them pass; may not edit them |
| Security, authorization, data retention | Human | Flags every touched path in the summary |
| Code inside an approved plan | Agent | Reports evidence, not a claim of success |
| Compile, Clippy and format fixes | Agent | Runs `just verify` |
| Cleanup and simplification | Agent proposes, human approves | Opens small separate PRs |

When the agent makes the same mistake twice, fix the harness, not the diff: add a lint, a test or one line in
AGENTS.md.

## Designing for scale

Layering keeps one codebase clean; it does not make the codebase or the system scale. These decisions do, and each is a
human decision recorded as an ADR.

As the codebase grows:
- Split by business area before adding more layers: `crates/billing/{domain,application,infrastructure}`. Areas call
  each other through a public API crate or events, never through internals.
- One area owns each table. No joins across areas.
- Put cross-process message types in one shared crate, so a protocol change fails to compile everywhere it is used.
- Schedule cleanup: a weekly agent run that looks for duplication, dead code and drift from the agreed patterns, and
  opens small PRs. Agents copy what is already in the repo, including the mistakes.

As load grows:
- Keep services stateless, with state in the database or queue, so adding instances is a deployment change.
- Make handlers idempotent and send cross-area messages through an outbox, so retries are safe.
- Decide once how ports are dispatched, generics or `Arc<dyn Port>`, and write it down. Agents otherwise mix both.
- Turn performance targets into benchmarks that run in CI for the hot paths. An agent optimises what a command
  measures.
- Add a tracing span at every port boundary.

## Formal verification

Add it as a ladder: each rung proves more and costs more, so only code that justifies the cost goes on the higher
rungs. The split of work does not change: a human states the property, the agent writes the harness or proof, a
checker decides.

| Rung | Tool | What it establishes | Use it on | Runs in |
|---|---|---|---|---|
| 1 | Types: newtypes, enums, typestate | Invalid states cannot be constructed | All of domain | Every `cargo check` |
| 2 | proptest | A property holds on thousands of random inputs | Every domain invariant | `just verify` |
| 3 | Kani | A property holds for every input within a bound; no panic or overflow | Money arithmetic, state transitions, parsers, any unsafe | `just prove`, own CI job |
| 4 | Loom or Shuttle | Loom: every interleaving of a small test. Shuttle: random interleavings of a larger one | Hand-written locks, caches, lock-free code | Own CI job |
| 5 | Verus | A full functional specification, with no bound, for the subset of Rust it supports | A small critical core: ledger, authorization | Own CI job |
| Design | TLA+, P or Stateright | The protocol has no bad state, checked before code exists | Sagas, outbox, retries, multi-node flows | Plan phase |

Start with rungs 2 and 3 on domain. That crate has no I/O and no async, which is what makes it provable, and it is
where a wrong rule costs most.

Why it suits agents. A checker rejects an invalid proof, so a hallucinated proof costs time but cannot pass
(Kleppmann). What no checker can tell you is whether the property is the right one. So the property is a human decision
and the proof is agent work.

In the loop:
1. Plan: the brief lists properties in plain words, for example "approving never changes the total" and "an approved
   invoice never returns to submitted".
2. A human writes or approves each property as a harness signature before implementation.
3. Implement: the agent writes the harness body and the code until `cargo kani` passes.
4. Verify: the reviewer reads every `kani::assume` and every bound first. A weakened assumption is the proof equivalent
   of a deleted test assertion, and the agent must list each one in its summary.

Kani in this workspace. Harnesses live next to the code and compile only under Kani:

```rust
// crates/domain/src/invoice.rs
// Plain value types (InvoiceId, UserId, Money, Status) carry:
//   #[cfg_attr(kani, derive(kani::Arbitrary))]
#[cfg(kani)]
mod proofs {
    use super::*;

    /// Any invoice the stored fields can legally describe.
    fn any_invoice() -> Invoice {
        let candidate = Invoice::restore(kani::any(), kani::any(), kani::any(), kani::any());
        kani::assume(candidate.is_some());
        candidate.unwrap()
    }

    #[kani::proof]
    fn approve_never_changes_total() {
        let mut invoice = any_invoice();
        let before = invoice.total();
        let _ = invoice.approve(kani::any());
        assert_eq!(invoice.total(), before);
    }

    #[kani::proof]
    fn approved_is_final() {
        let mut invoice = any_invoice();
        kani::assume(invoice.status() == Status::Approved);
        assert!(invoice.approve(kani::any()).is_err());
    }
}
```

Derive `kani::Arbitrary` only on plain value types. For a type with invariants, a derived value can be a state no
transition reaches, so build it through a validating constructor (`Invoice::restore` returns `None` for impossible
field combinations) and `kani::assume` the result.

The `unexpected_cfgs` line in the lints table above stops the unknown-cfg warning.

```just
prove:
    cargo kani -p domain
```

Keep `just prove` out of `just verify`: proofs are slower than tests, so run them in a separate CI job that must pass
before merge. For a first pass with no source changes, `cargo kani autoharness -Z autoharness` generates harnesses
itself and checks every eligible function for panics and undefined behaviour.

Limits:
- Kani is bounded. Loops need an unwind bound, concurrency is not supported, and proofs over heap structures of unknown
  size or string parsing scale poorly (Kani docs). Use rung 4 for concurrency.
- A generated harness with unconstrained inputs is a triage signal, not a safety proof. The Rust standard library
  campaign says so of its own 16,748 generated harnesses, against 725 written by hand.
- Verus costs real proof code: its published case studies report about 5 proof lines per implementation line (Kani
  paper). Agents now write much of it; the best setup in a Microsoft Research study completed over 80% of 849 proof
  tasks. That is a benchmark, not your codebase.
- A proof covers the property as written. A weak property proves little, however green the run.

Who does this. AWS uses Kani on Firecracker and s2n-quic, and the standard library campaign runs Kani, ESBMC, VeriFast
and Flux in CI.

## Evidence

Teams that run coding agents at scale report the same four controls: a plan before code, a short instruction file,
rules enforced by tooling, and review by something other than the author. The two independent studies add that speed
without those controls costs stability.

| Source | What it reports | Used here for |
|---|---|---|
| OpenAI: Harness engineering, Feb 2026 | About 1M lines and 1,500 PRs in five months with no hand-written code, by 3 then 7 engineers. AGENTS.md is about 100 lines and acts as a table of contents. Each business domain has fixed layers with one-way dependencies, enforced by custom linters whose errors say how to fix. Cleanup took about 20% of the week until background agents did it. | Short AGENTS.md, enforcement by command, scheduled cleanup, split by business area |
| Anthropic: Claude Code best practices | Output quality drops as the context window fills. Explore, plan, implement, commit. Give the agent a check it can run and ask for evidence. Prune the instruction file, because rules in a long one get ignored. Review in a fresh context, since the author is biased toward its own code. | Workflow loop, `just verify`, second-agent review |
| HumanLayer: Advanced context engineering, Aug 2025 | Research, plan, implement, with context kept at 40 to 60% full. Human review goes on research and plan. About 35k lines shipped into a 300k-line Rust codebase in 7 hours. A second attempt on another project failed on shallow research; the author says the method needs an engaged expert. | Fresh context per phase, plan gate |
| Stripe: Minions, part 2, 2026 | More than 1,300 agent-written PRs merged per week, each reviewed by a human. Workflows mix fixed steps (lint, push) with agent steps. Lint runs locally before push. Two CI rounds at most, then a human takes over. Rules are scoped to subdirectories, not global. | Retry cap, per-crate rule files |
| Thoughtworks: Harness engineering, 2026 | Guides steer the agent before it acts; sensors check after. Deterministic sensors are reliable; AI review is probabilistic. No sensor catches overengineering or a misunderstood request, and relying on AI-written tests is "not good enough yet". | Human-approved acceptance tests, plan gate |
| Microsoft: Pragmatic Rust Guidelines, AI | For agent-friendly Rust: idiomatic APIs, documented public items with examples, newtypes over primitives, APIs that can be unit tested, coverage of observable behaviour. | Rust rules in AGENTS.md |
| Bun's Rust rewrite, via InfoQ, 2026 | 535k lines of Zig ported by 64 parallel agents: one implementer, two reviewers in isolated contexts, one fixer. Validation was an existing test suite with over a million assertions, written in another language. 19 semantic regressions still got through, and Zig's creator questioned trusting the suite for unreviewed code. | Separate reviewer, tests the agent did not write |
| AWS Hydro, via The New Stack, Oct 2026 | Agents write most of a Rust framework; one PR reached about 5,000 lines. Because agents write both code and tests, the team moves checks into the compiler, outside the agent's control. | Types and lints before review |
| Prime Intellect: Rewriting Prime Agent in Rust, Oct 2026 | Nine crates with a one-way dependency graph that Cargo enforces, and one shared crate of message types. | Workspace layout, shared types crate |
| DORA 2025 report, Sep 2025 | Nearly 5,000 respondents. AI adoption goes with higher delivery throughput and lower stability. Teams with loosely coupled architecture and fast feedback gain; tightly coupled teams gain little. | Why boundaries and fast checks come first |
| METR randomized trial, Jul 2025 | 16 experienced developers, 246 tasks in mature repositories: 19% slower with early-2025 tools while believing they were about 20% faster. METR marks this as out of date and published newer data in Feb 2026. | Measure outcomes; the feeling of speed is not evidence |

All but DORA and METR are companies describing their own work, not controlled studies. They also disagree on one point:
OpenAI and Bun let agents review agents, while Stripe keeps a human on every PR. For a product you have to maintain,
keep the human.

## Test record

Every snippet in "Enforce it with commands" was run on 2026-11-24 against a six-crate workspace built to this layout,
using Rust 1.97.0, just 1.59.0, cargo-deny 0.22.1 and cargo-nextest 0.9.152. `just verify` passes on the clean
workspace, and each gate fails when its rule is broken.

| Deliberate violation | Gate | Result |
|---|---|---|
| `.unwrap()` in domain | Clippy `unwrap_used` | Fails |
| `std::env::var` in application | Clippy `disallowed-methods` | Fails and prints the reason text |
| unsafe block in domain | `unsafe_code = "forbid"` | Fails |
| sqlx added to application | cargo-deny bans, check-deps.sh | Both fail |
| serde added to domain | check-deps.sh | Fails; cargo-deny passes |
| application depends on infrastructure | check-deps.sh | Fails; cargo-deny passes |
| Wrong assertion in a doc example | `cargo test --doc` | Fails; nextest still reports 7 of 7 passed |

The run changed three things in this doc: the allow line for files under `tests/`, the arguments to `cargo deny check`,
and the single `[workspace.lints.rust]` table.

Not run: the Kani harness. Kani 0.68.0 installs, but it needs the nightly-2026-08-21 toolchain, and the host that
serves it was blocked in the test environment. The same two properties pass as proptest tests, and the `-p` flag, the
autoharness subcommand and `derive(Arbitrary)` were checked against the installed Kani. To close the gap locally:
`cargo install --locked kani-verifier && cargo kani setup && just prove`.

## Changes from the original draft

Twelve things changed; the first four were errors, the rest were rules with nothing behind them.

| Original | Now | Why |
|---|---|---|
| Brief scoped to three crates but required a new trait in ports | Scope lists every crate the design touches | The brief contradicted itself |
| Approval rule left to application | `Invoice::approve` in domain | A state transition is a domain rule |
| No crate depended on infrastructure | Binaries wire it in | Nothing could construct the implementations |
| nextest as the only test command | Plus `cargo test --doc` | nextest skips doctests |
| Boundaries "enforceable by Cargo" | cargo-deny bans and a `cargo tree` check | Cargo only rejects cycles |
| "No unwrap()" as a written rule | Clippy lints deny it | `-D warnings` does not cover it |
| Different Clippy and test commands per section | One `just verify` | Agent, human and CI must run the same thing |
| A new InvoiceApprovalRepository | Reuse InvoiceRepository | A repository per use case is needless abstraction |
| Exact crate versions in AGENTS.md | Pointer to `[workspace.dependencies]` | Copies go stale |
| Self-review by the agent that wrote the code | Second agent in a fresh context | The author is biased toward its own code |
| Root file "under roughly 200 lines" | About a page, used as a table of contents | OpenAI reports about 100 lines; long files get ignored |
| Nine-crate example cited as proof of narrow AI context | Cited for layout only | The source gives maintenance and boundaries as reasons, not agent context |

Not verified: the Ardan Labs and hda.daz.is pages the original cites could not be opened, so nothing here rests on them
alone.

Open decision: banning serde from domain forces DTO mapping at every edge. Keep the ban if the domain model must stay
independent of storage and wire formats; drop it if mapping code becomes most of each diff.
