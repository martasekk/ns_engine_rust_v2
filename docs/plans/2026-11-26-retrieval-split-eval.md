# Retrieval split eval: was the evidence in front of the model, or was the reply wrong anyway?

**Date:** 2026-11-26. **State:** started on the owner's "start" (section 5 points 1, 2, 4 and 5 taken as approved; the paid
pass stays his to start); the plan is not reviewed; RQ-1 and RQ-2 done on branch `retrieval-eval` (`0e238cd`, `7937978`, review fixes `0e73ea6`), not
merged, not pushed; **RQ-3 done and reviewed (`aa517fa`, review fixes `b51ecd8`, on `retrieval-eval`, gates green)**: with nsmodels on this PC five of six questions ran past the shipped 800 ms budget, so its hybrid column is not a clean hybrid number. A second way to run that arm, through a hosted encoder (`--remote`, branch `remote-encoder` on top of `retrieval-eval`: the encoder `e8b45a4`, the arm `b9e7159`, review fixes `e1f3d16`, gates green, not merged, not pushed), gave a clean one: 50/52 against 22/52 lexical (Log, 22:50 UTC to 23:20 UTC). **RQ-4 built (`3603fab`, gates green, not run against a provider)**: `--live` and `--score`. **RQ-4 run on 2026-12-01** (smoke and full pass on Jev Router, $0.36 for 60): with the owner's verdicts, 30 errors, all search, lean: search (Log). Next: RQ-6.
**Base:** `main` at `cbdc0ae`. **Rules:** `~/.claude/CLAUDE.md`, `~/.claude/rules/rust.md`.
**Step ids:** `RQ-<n>`. **Branch for the work:** `retrieval-eval` (commit per step after its gates pass; no push).
**Related:** `2026-11-26-classifier-router.md` (a lookup routed to a tier without tools is one of the outcomes
counted here; JR-1's route set is a second labelled set in the same style) and `2026-11-26-public-datastore.md`
(RQ-5 waits on DS-6 to DS-8).

Today `ns-app eval` drives scripted models over `InMemoryStore` and checks, for ten hand-built abilities, what was
put into the context. It never runs the SQLite search the shipped bot uses (`crates/memory-sqlite`), never grades a
real reply, and has no set of labelled questions. So when the bot answers wrongly, nothing says whether the fact
was missing from the prompt or was there and the reply was still wrong. Those two need different work: better
search and routing for the first, prompt work and a reply check for the second.

Done means: for a fixed set of labelled questions, one table says how often the evidence was shown, how often the
reply was right, and what share of the errors lies on the search side and on the reply side, per kind of question;
the rule of section 2 (D6) has been applied to it; and every step below is `done` with its gates green.

Out of scope:
- Changing search, routing, the prompt or the guards. This plan only measures. Exception, 7 Dec: RQ-6(b), diacritic folding in `lexical_rank`, was built on branch `rq6-folding` after the owner's pick (Log, 2026-12-07).
- The rule that a Chat-tier turn makes no embedding call (`a_chat_tier_turn_issues_no_embed_call`,
  `crates/engine/tests/turn_loop.rs`). The eval gives numbers for that decision; it does not take it.
- A model judge. Replies the automatic check cannot decide are read by a person.
- The ten abilities of `ns-app eval` and `eval-ledger.json`. Neither changes.

**Not verified:** nothing here was built or run. The code was read at `cbdc0ae`. Background is the paper "The
Reasoning Bottleneck in Graph-RAG" (arXiv 2603.14045v3), which found that most errors of a small model came after
retrieval; it tested only two Llama models on English benchmarks, so its numbers say nothing about this bot.

**The part with the most value cannot be measured yet.** A shop bot is mostly asked about products, and the
product tools do not exist until DS-6 to DS-8. RQ-1 to RQ-4 build and prove the eval on memory questions (what the
customer said earlier), which the engine answers today. RQ-5 adds product questions as a fixture and one more place
to read evidence from.

## 1. What is measured

**Terms.**
- **Gold:** the key of the fact that holds the answer (later, RQ-5: a `ProductId`).
- **Shown:** was the gold in front of the model during the turn? For a memory question there are two places, both
  already recorded in the session's event log:
  - the prompt: `EventKind::ModelCall { manifest }`, where `ContextManifest.fact_keys` lists the fact keys
    rendered, in order;
  - a `recall` result: `EventKind::ToolReturned { outcome }`, whose text has one line per fact,
    `from memory, <key> is <value>` (`recall_outcome`, `crates/engine/src/turn/retrieval.rs`).
- **Verdict:** `right`, `wrong` or `abstained`. Automatic part: the reply and the accepted answers are lower-cased
  and stripped of Czech diacritics, and the reply is `right` when every answer group has one of its variants in
  it. Everything else is read by a person and written into a verdict file.

**The ten outcomes.**

| Question | Shown | Verdict | Outcome | Side |
|---|---|---|---|---|
| answerable | shown | right | `Right` | |
| answerable | any other | right | `RightUnshown` (read by hand) | |
| answerable | not offered | wrong or abstained | `NotOffered` (RQ-5 only: the tier carried no search tool) | routing |
| answerable | not searched | wrong or abstained | `NotSearched` (RQ-5 only: the tool was there, not called) | routing |
| answerable | missed | abstained | `MissAbstained` | search |
| answerable | missed | wrong | `MissAnswered` (a reply made up after a miss) | search |
| answerable | shown | wrong | `WrongWithEvidence` | reply |
| answerable | shown | abstained | `AbstainedWithEvidence` | reply |
| unanswerable | | abstained | `RightlyAbstained` | |
| unanswerable | | answered | `MadeUp` | |

The graph_engine plan `docs/plans/search/search-quality-eval.md` uses the same table for its mail chat, so the two
products can be read side by side.

**Arms of the free run** (no model, RQ-2 and RQ-3): the tier as the configured router routes the question; the
tier forced to Task; and Task with `[recall] hybrid = true`. The engine gates hybrid search with
`recall_hybrid && tier != Chat`. On the lexical path facts are not searched through FTS5 (corrected 2026-11-26 in
RQ-1; `fts_query` serves only the event and digest searches): `SqliteStore::search_facts` loads the scope's facts
and ranks them with `nscore::lexical_rank` (`crates/core/src/memory.rs`), where a question token of three or more
characters hits when it is a substring of the fact's key or value, lower-cased, with no diacritic folding. So a
question's longer word form misses the shorter word in the fact (`kotouče` against `kotouč`), a shorter one can
still hit, and a question typed without diacritics misses a fact written with them. The arms show how much that
costs.
Corrected 2026-11-26 in RQ-2: with hybrid off, the routed arm and the Task arm cannot differ. The fact search runs
at every tier (`crates/engine/src/turn/prompt.rs:88-96`, `turn/reply.rs:74`) and the tier only gates hybrid, so
the two lexical arms always give the same coverage. They can differ from RQ-3 on (hybrid), and where a Deep
turn's pre-emptive `recall` result is read (RQ-4).

## 2. Decisions

- **D1. The eval runs on `SqliteStore`, not `InMemoryStore`.** The point is the shipped search path.
- **D2. Evidence is read from the event log**, not from a test double. `ContextManifest` was added for exactly this
  question (its doc comment: which facts were present on the turns that were graded badly).
- **D3. Made-up data only.** Every fact and question is invented for a made-up shop customer. No customer or shop
  data enters the fixture.
- **D4. The runner lives in `app/`**, which already depends on `ns-memory-sqlite`, `ns-llm`, `toml` and `serde`.
  The pure part (the outcome table, the automatic check) lives in `ns-testkit`. No new dependency edge.
- **D5. Its own ledger.** Results go to `recall-ledger.json`, written and compared with the previous row the way
  `eval-ledger.json` is. The existing ledger's row format does not change.
- **D6. The reading rule, fixed now.** Errors are the routing-, search- and reply-side outcomes of answerable
  questions. Fewer than 10 errors: too few to split; add harder questions. Otherwise the side with at least 60% of
  the errors is the lean; with no such side there is no lean and the owner picks. Shares are printed with their
  95% Wilson interval. `MadeUp`, `RightUnshown` and the per-arm coverage are shown beside it.
- **D7. The question set is fixed before any run.** Later edits are recorded in this file's Log with the date.

## 3. Where it touches the code

| Place | Change |
|---|---|
| `crates/testkit/src/split.rs` (new), `crates/testkit/src/lib.rs` | the pure outcome table, the automatic check, the tally |
| `crates/engine/src/script.rs` | a `FixedTier` router double (`impl Router`), beside `ScriptedEmitter` |
| `app/src/recall_eval.rs` (new) | the fixture loader, the runner, the scorer, the ledger |
| `app/src/cli.rs` | the subcommand `eval-recall`, beside `eval` and `grade` |
| `app/fixtures/recall_questions.toml` (new) | 60 questions and a pool of distractor facts |
| `.gitignore` | `/recall-ledger.json`, `/eval-runs/` |

Nothing on the turn path changes. `Engine::new(parts: HarnessParts, cfg: EngineConfig)` is called as it is.

## 4. The contract

```rust
// crates/testkit/src/split.rs: pure, no I/O, no new dependency
pub enum Shown { NotOffered, NotSearched, Missed, Shown }
pub enum Verdict { Right, Wrong, Abstained }
pub enum Case { Answerable { shown: Shown, verdict: Verdict }, Unanswerable { abstained: bool } }
pub enum Outcome { Right, RightUnshown, NotOffered, NotSearched, MissAbstained, MissAnswered,
                   WrongWithEvidence, AbstainedWithEvidence, RightlyAbstained, MadeUp }
pub enum Lean { TooFewErrors, Routing, Search, Reply, NoLean }
pub struct Split { /* a count per Outcome */ }
pub fn outcome(case: Case) -> Outcome
pub fn fold_cs(text: &str) -> String
pub fn auto_right(answers: &[Vec<String>], reply: &str) -> bool
pub fn tally(outcomes: &[Outcome]) -> Split
pub fn lean(split: &Split) -> Lean
pub fn wilson(hits: u32, n: u32) -> Option<(f64, f64)>

// crates/engine/src/script.rs
pub struct FixedTier(pub Tier);
impl Router for FixedTier { /* every input routes to the tier, with every tool */ }
```

The fixture (`version = 1`):

```toml
[[distractor]]              # about 300 facts shared by every question
key = "shop.returns.days"
value = "14"

[[question]]
id = "m001"
lang = "cs"
kind = "direct"             # direct | other-wording | word-form | no-diacritics | two-facts | unanswerable
facts = [{ key = "order.2231.status", value = "odesláno 12. 3." }]   # seeded on top of the pool
prior = []                  # earlier user turns of the same session, if the question needs them
text = "Kdy jste odeslali objednávku 2231?"
gold = ["order.2231.status"]
need = "any"                # any | all
answers = [["12. 3.", "12.3."]]   # every group needs one of its variants
```

60 questions, 48 Czech and 12 English: 15 direct (the question uses the fact's words), 12 other wording, 10 word
form, 5 without diacritics, 10 two facts (`need = "all"`), 8 unanswerable. Gold facts stay out of the `user.`
prefix, because pinned facts are always shown.

## 5. Approvals needed before any code

1. New public items: the `split` module in `ns-testkit` and `FixedTier` in `ns-engine` (section 4).
2. A new `ns-app` subcommand `eval-recall` and a new ledger file `recall-ledger.json`. No change to
   `eval-ledger.json`, the event log or any table.
3. A paid pass (RQ-4) with the configured provider key. The questions are made-up text.
4. Two lines in `.gitignore`.
5. No new dependency.

## 6. Steps

Gates for every step that changes Rust (slot dir under `cargo-targets\`, at most two builds at once):
`cargo fmt -p <crate> -- --check`; `cargo clippy -p <crate> --all-targets --target-dir <slot> -j 8 -- -D warnings`;
`cargo test -p <crate> --target-dir <slot> -j 8`. Workspace clippy is known red on `ns-core` until rules-rebuild
RR-0b; no step here touches `ns-core`.
Corrected 2026-11-26 (RQ-1): `cargo clippy -p <crate>` also lints the workspace crates the named one depends on, so
as written it stops on `ns-core` (`large_enum_variant`, `crates/core/src/event.rs:15`). With `--no-deps` only the
named crates are linted: `ns-testkit` is clean, and `ns-app` is red on one older line (`single_match`,
`app/src/budget.rs:101`, unchanged since `f9273a5`). Both belong to RR-0b; until it lands the clippy gate of a step
that touches `ns-app` cannot be green, and the step says so.

### RQ-1. The question fixture and the pure split
Depends on: approval 1. Files: `app/fixtures/recall_questions.toml`, `crates/testkit/src/split.rs`,
`crates/testkit/src/lib.rs`, `app/src/recall_eval.rs` (the fixture types, the loader and its checks only).
The loader refuses a duplicate id, an empty text, an unanswerable question with gold or answers, an answerable one
without them, a gold key that no seeded fact has, and an unknown version.
Acceptance: the fixture parses and the counts per kind are asserted; `outcome` is checked on all 14 cases against
the table of section 1 (the whole input space, so no property-test tool is needed); the counts of `tally` add up to
the number of outcomes on 1,000 sequences from a fixed seed; one loader test per refusal; `fold_cs` and
`auto_right` tests with Czech text.

### RQ-2. Coverage on the SQLite path, with no model and no network
Depends on: RQ-1, approval 2. Files: `app/src/recall_eval.rs`, `app/src/cli.rs`, `crates/engine/src/script.rs`,
`app/tests/recall_eval.rs`, `.gitignore`.
`ns-app eval-recall [<ledger-path>]`. For each question: `SqliteStore::open` on a temp file, `put_fact` for the
pool and the question's facts, an `Engine` built from `HarnessParts` with that store and a `ScriptedEmitter` that
answers in plain text at once. It runs the prior turns, then the question, and reads the `ModelCall` event of the
question's turn: shown means the gold key is in `manifest.fact_keys`. Two arms: the tier as
`KeywordRouter::default()` routes it, and `FixedTier(Tier::Task)`. Hybrid stays off. The output is a table of kind
by arm, the count of questions per routed tier, and a row in `recall-ledger.json`.
Acceptance: the command runs with the network off; a three-question test fixture proves the mechanism (a question
that repeats the fact's own words has its key in `fact_keys`; a question about a fact that is not in the store
does not; the forced arm's manifest says `tier = Task`); the full table is pasted into this file.

### RQ-3. The hybrid arm (`--local`)
Depends on: RQ-2. Files: `app/src/recall_eval.rs`.
With nsmodels running on loopback, `ns-app eval-recall --local` adds the arm "Task, hybrid on", using the encoder
the app builds for hybrid recall. Without nsmodels the command says so and exits non-zero; it never falls back to
the lexical arm silently.
Acceptance: the table with three arms is pasted into this file, with the time per question.

### RQ-4. Live replies and the split (paid)
Depends on: RQ-2, approval 3. Files: `app/src/recall_eval.rs`, `app/src/cli.rs`.
`ns-app eval-recall --live --config <file> --out <dir> [--first N]` builds the engine with `build_engine`
(`app/src/factory.rs`) and the configured emitter, uses a fresh seeded store per question, and saves per question
the reply text and the turn's events as JSON under `<dir>` (default `eval-runs/`, ignored by git).
`ns-app eval-recall --score <dir> [--verdicts <file>]` reads those files offline: shown is the gold key in any
`ModelCall` manifest of the turn or in a `recall` result; then the verdict, the outcome, the table, the lean. A
reply nobody has decided is listed under `to_read`; the output then says it is incomplete and gives no lean.
Acceptance: a scripted run of `--score` on recorded made-up files gives the same bytes twice; `--first 5` live,
with the tokens read from the `ModelCall` usage and the cost of all 60 worked out from them; the owner starts the
full pass; the complete table is pasted into this file as ids and counts.

### RQ-5. Product questions
Depends on: DS-6 to DS-8 of the datastore plan, and the answer to Q3.
About 40 questions in the four groups of DS-1 (exact name or model, word form, parameters only, typo or no
diacritics), plus price, availability and unanswerable ones, each with a gold `ProductId`. Shown is read from the
`search_products` and `get_product` results in `ToolReturned`; `NotOffered` and `NotSearched` are read from
`ContextManifest.tool_names` and the turn's `ToolCalled` events. Not planned in detail until DS-6 fixes the shape
of a tool result.

### RQ-6. Read the table
Depends on: RQ-4 (and again after RQ-5).
Apply D6. Write the result and the chosen next work into this file and into the plans it changes: the router plan
when routing leans, the datastore plan when search leans.

### Not scheduled
- A model judge for the verdicts.
- Running the free arms inside `cargo test --workspace`.

## 7. Open questions

- **Q1. Run the paid pass on memory questions now, or wait until product questions exist?** Recommended: now. It
  is 60 turns, priced by the 5-question smoke first, and it is run again after RQ-5.
- **Q2. Which model for the pass?** Recommended: the emitter the shop bot will ship with.
- **Q3. May a frozen export of the public catalogue (about 300 products) be committed as the RQ-5 fixture?** Single
  items sell out, so gold product ids need a snapshot that does not change.
- **Q4. Who writes the 60 questions?** Recommended: a session drafts all of them (the data is made up) and the
  owner reads them once before the first run.

## 8. Risks

- **The engine may be harder to build outside the test harness than assumed.** RQ-2 assumes `HarnessParts` accepts
  a `SqliteStore`; the testkit fixtures use `InMemoryStore`. If it does not fit, RQ-2 stops and says what is
  missing.
- **Diacritics.** Checked in RQ-1: the fact path does not use FTS5, and `lexical_rank` does not fold diacritics.
  The five "no diacritics" questions therefore get no lexical hit on their gold fact; RQ-2 shows whether the
  prompt receives the fact another way, and the hybrid arm whether the encoder bridges them.
- **Wide intervals.** With 20 errors, a 60% share has a 95% interval of about 39% to 78%. D6 therefore asks for at
  least 10 errors and names no lean below 60%.
- **The automatic "right" can overcount:** the answer string may sit in a wrong sentence. Answers are kept specific
  (a number, a date, an order code).
- **The coverage depends on the distractor pool.** The pool is part of the fixture and changes only with a Log
  entry.
- **Cost.** At the default prompt budget of 6,000 tokens and up to three model calls a turn, the pass is at most
  about 1.1 million input tokens. The price depends on the model (Q2); the smoke gives the real figure.

## Log

- 2026-11-26: plan written. Nothing built.
- 2026-11-26: the owner said "start". RQ-1 written in the worktree `ns_engine_rust_v2-retrieval-eval` (branch
  `retrieval-eval`, from `cbdc0ae`); NOT committed. Files: `crates/testkit/src/split.rs` (new),
  `crates/testkit/src/lib.rs`, `app/src/recall_eval.rs` (new), `app/src/main.rs` (one `mod` line, with
  `#[allow(dead_code)]` until RQ-2 uses it), `app/fixtures/recall_questions.toml` (303 distractors, 60 questions).
  Gates: fmt ok for both crates; clippy `-p ns-testkit --all-targets --no-deps -- -D warnings` ok; clippy for
  `ns-app` red on `app/src/budget.rs:101` only (older code); `cargo test -p ns-testkit -p ns-app`: 313 passed,
  0 failed, 1 ignored (needs nsmodels). Logs: `C:/cargo-targets/rq-gates-1.log` to `rq-gates-3.log`.
  Found: facts are ranked by `lexical_rank`, not FTS5 (sections 1 and 8 corrected). The loader also refuses a
  gold key under `user.` and an empty answer group or variant. `Outcome`'s list of all values is private; RQ-4
  will need it public. Answer variants that are still loose: m020, m023, m024, m025, m042.
  Waits on the owner: commit RQ-1 although clippy is red on the older line, or fix that line first.
- 2026-11-26: the owner, asked: "Fix the line first". `app/src/budget.rs:101` is now an `if` (commit `a996147`,
  no change in behaviour), and RQ-1 is committed as `0e238cd` on `retrieval-eval`. Gates on that tree: fmt ok;
  `cargo clippy -p ns-testkit -p ns-app --all-targets --no-deps --target-dir C:/cargo-targets/rq -j 8 -- -D warnings`
  ok; `cargo test -p ns-testkit -p ns-app`: 313 passed, 0 failed, 1 ignored (log `C:/cargo-targets/rq-gates-4.log`).
  **RQ-1: done.** Not merged, not pushed. Gate command for the later steps: clippy with `--no-deps`.
- 2026-11-26: RQ-2 written in the worktree and checked by the main session; NOT committed. Files:
  `crates/engine/src/script.rs` (`FixedTier` and its test), `app/src/recall_eval.rs` (runner, table, ledger),
  `app/src/cli.rs` (the `eval-recall` dispatch), `app/src/main.rs` (the `dead_code` allow removed),
  `app/tests/recall_eval.rs` (new), `.gitignore` (two lines).
  Gates (log `C:/cargo-targets/rq-gates-7.log`): `cargo fmt -p ns-app -- --check` ok; clippy
  `-p ns-app --all-targets --no-deps -- -D warnings` ok; `cargo test -p ns-app -p ns-engine`: 452 passed, 0 failed,
  1 ignored. Red on older code this step did not touch: `cargo fmt -p ns-engine -- --check` (four files under
  `crates/engine/src/turn/`: `accounting.rs`, `memory.rs`, `mod.rs`, `retrieval.rs`; `script.rs` is clean) and
  clippy for `ns-engine` (one line, `crates/engine/tests/turn_loop.rs:3866`, a `for` over a single element).
  The table, `ns-app eval-recall <temp ledger>`, 35 s, exit 0; a second run compares as unchanged:
  ```
  recall coverage: gold fact keys in the ModelCall manifest (sqlite, lexical, hybrid off, scripted emitter, no requests)
  kind              n    routed      task
  direct           15     15/15     15/15
  other-wording    12      0/12      0/12
  word-form        10      0/10      0/10
  no-diacritics     5       0/5       0/5
  two-facts        10      7/10      7/10
  all answerable   52     22/52     22/52
  unanswerable: 8 questions, no gold, left out of the counts
  routed tier (KeywordRouter::default, all 60 questions): chat 58, deep 1, task 1
  not shown (both arms): m016 to m042, m044, m048, m050
  ```
  How to read it: the zeros of `other-wording`, `word-form` and `no-diacritics` restate how RQ-1 built those
  kinds (a test pins that they have no lexical hit), so they are not a finding about real questions. What the
  run adds: the mechanism works on the SQLite path; the 303 distractors do not push a direct hit out of the
  prompt (15/15); three two-fact questions lose one of their facts; and 58 of 60 questions route to Chat, the
  tier where hybrid never runs.
  Found: `HarnessParts.memory` is an `Arc<dyn MemoryStore>` and takes a `SqliteStore` (the section 8 risk is
  closed). `ScriptedEmitter` alone books no usage, so no `ModelCall` event is written; the runner wraps it in a
  small emitter that books a zero usage, as `nstestkit::eval` does privately. The ledger row carries a fixture
  fingerprint and no commit, because `eval.rs` keeps its commit helpers private. The run was not tried with
  the network switched off; that it opens no socket is from reading the code.
  Waits on the owner: commit RQ-2 with ns-engine's older format and clippy errors named, or fix those first.
- 2026-11-26: the RQ- steps moved to a session of their own in the ns engine project (they had been carried by a
  graph_engine session). It checked the entry above against the worktree and the gate logs. Two corrections: the
  format results named there are in none of `rq-gates-5.log` to `rq-gates-7.log` (they were run again, below), and
  the table's last line was condensed by hand; the command prints one `not shown` line per arm with every id (the
  same 30 questions on both).
- 2026-11-26: the owner, asked: "Fix them first". The older ns-engine errors are fixed in `9399654`: rustfmt on
  `crates/engine/src/turn/{accounting,memory,mod,retrieval}.rs` (four blank lines removed, two signatures
  wrapped in `memory.rs`) and `crates/engine/tests/turn_loop.rs:3866`, where `for role in ["emitter"]` became a
  `let` with the assertion and its message unchanged. No other branch or worktree changes those five files
  (checked against `main`, `datastore`, `flows`, `flow-editor-fixes`, `prompt-cache-phase1`). RQ-2 is committed
  as `7937978`. Gates on that tree (log `C:/cargo-targets/rq-gates-8.log`): `cargo fmt -p ns-app -- --check` and
  `-p ns-engine` ok; `cargo clippy -p ns-app -p ns-engine --all-targets --no-deps --target-dir C:/cargo-targets/rq
  -j 8 -- -D warnings` ok; `cargo test -p ns-app -p ns-engine`: 452 passed, 0 failed, 1 ignored;
  `ns-app eval-recall <temp ledger>` exit 0 with the same table (22/52 on both arms, fixture `88f5142c111e2720`).
  **RQ-2: done.** Not merged, not pushed. Still open on RQ-2: the run was not tried with the network switched
  off, and a review by an agent that did not write the code was started after the commit (its result goes in
  the next entry).
- 2026-11-26: **RQ-2 reviewed by an agent that did not write it, and the review applied** (`0e73ea6`). The
  reviewer ran the built command twice in an empty folder with every key variable removed and got the Log's
  numbers. Must-fix: none; nothing found makes the 22 of 52 wrong. Its checks of the measurement: only the
  question's own turn is read; there is one `ModelCall` a turn; the result does not depend on the clock (every
  seeded fact has 0 credits, so the activation bonus is exactly 0), on run order, on leftover files or on line
  ends; the three two-fact losses are not ties (m044: the carrier fact scores 1 against distractors that score
  2; m048: `body` against `bodů`; m050: no hit); the engine the runner builds selects facts and routes as the
  one `factory.rs` builds from the default config (it differs in having no tools, no summarizer and a no-op
  consolidator, none of which reaches the facts).
  Fixed in `0e73ea6`, all in `app/src/recall_eval.rs`:
  - the ledger types refuse unknown fields: `ns-app eval-recall evolution-ledger.json` would have read that
    file as an empty ledger and overwritten it; it is now reported and left as it is (tried on a copy);
  - `QuestionId` newtype; `ArmRow.arm` is `Arm` and `KindCell.kind` is `Kind`; the ledger JSON is unchanged;
  - the comparison names an arm or a kind that disappeared since the previous row;
  - two tests that can fail where the old ones could not: `a_prior_turn_does_not_show_the_gold` (fails when
    `probe` reads earlier turns too) and `the_eval_engine_matches_the_shipped_defaults` (the memory, recall and
    router values the runner uses against the config defaults, and `recall_top_k <= relevant_max`).
  Gates (log `C:/cargo-targets/rq-gates-9.log`): fmt ok for `ns-app` and `ns-engine`; clippy `-p ns-app
  -p ns-engine --all-targets --no-deps -- -D warnings` ok; `cargo test -p ns-app -p ns-engine`: 457 passed,
  0 failed, 1 ignored. The command's output as it prints it (the acceptance's "full table"; a second run on the
  same ledger ends with `unchanged since the previous row: routed 22/52, task 22/52.`):
  ```
  recall coverage: gold fact keys in the ModelCall manifest (sqlite, lexical, hybrid off, scripted emitter, no requests)
  kind              n    routed      task
  direct           15     15/15     15/15
  other-wording    12      0/12      0/12
  word-form        10      0/10      0/10
  no-diacritics     5       0/5       0/5
  two-facts        10      7/10      7/10
  all answerable   52     22/52     22/52
  unanswerable: 8 questions, no gold, left out of the counts
  routed tier (KeywordRouter::default, all 60 questions): chat 58, deep 1, task 1
  not shown, routed: m016 m017 m018 m019 m020 m021 m022 m023 m024 m025 m026 m027 m028 m029 m030 m031 m032 m033 m034 m035 m036 m037 m038 m039 m040 m041 m042 m044 m048 m050
  not shown, task: m016 m017 m018 m019 m020 m021 m022 m023 m024 m025 m026 m027 m028 m029 m030 m031 m032 m033 m034 m035 m036 m037 m038 m039 m040 m041 m042 m044 m048 m050
  ledger: <temp>/recall-ledger.json · fixture 88f5142c111e2720
    first row in this ledger, nothing to compare with.
  ```
  Left open by the review:
  - **A commit id in the ledger row** (D5 says "the way `eval-ledger.json` is", and that ledger's rows carry
    one). It needs a helper of `app/src/eval.rs` made `pub(crate)`, a file outside RQ-2's list: waits on the
    owner's yes.
  - **Network off:** still not tried. The reviewer sampled the process's TCP and UDP endpoints nine times
    during a run and saw none, and the run reads no key; that is sampling, not proof.
  - **For RQ-4:** `Probe::add` joins the fact keys of every `ModelCall` of a turn, so with `need = "all"` one
    gold key in the first call and the other in the second would count as shown though no single prompt held
    both, and `tier` is the first call's only. Harmless with one scripted call a turn; RQ-4 decides it.
  - Smaller: the command ignores `config.toml` and measures the compiled defaults (the drift test ties them to
    the config defaults); two runs at the same moment on one ledger can lose a row; a broken database copy
    would read as "not shown", with the 15/15 of `direct` as the only canary.
- 2026-11-26, late evening: **hand-over; RQ-3 not started.** The owner, asked whether to start nsmodels so RQ-3
  could be built: "Yes, start it". It was not started: the hybrid path the app ships needs
  `nsmodels serve --model quality --rerank` (bge-m3 and the reranker, about 5 GB), and the PC had 2.8 GB of
  memory available while a live datastore run was planned. From `C:\Users\Acemagic\models`:
  `.venv/Scripts/python.exe -m nsmodels serve --model quality --rerank`, health on `http://127.0.0.1:7374/health`.
  A builder for RQ-3 was started and stopped within a minute; the worktree is clean at `0e73ea6`.
  What RQ-3 must take care of beyond its step text:
  - the hybrid path can quietly become the lexical one: `[recall] rerank_budget_ms` (800 ms) returns the
    lexical list when it runs out, the encoder client takes itself out after two unreachable calls, a request
    times out after 2 s, and a fact may have no stored vector. Each must show in the command: it fails, or it
    counts the fallbacks per arm and records them in the ledger row. Lexical numbers are never printed as the
    hybrid arm;
  - the store is built as the app builds it (`crate::models::encoder`, `recall_tuning`, `[models] enabled`,
    `[recall] hybrid`), every other value from the config defaults, and the drift test
    `the_eval_engine_matches_the_shipped_defaults` is extended to them;
  - the dispatch line in `app/src/cli.rs` has to pass the flag on: one line in a file outside the step's list;
  - `--live` stays refused until RQ-4.
  The owner then asked for a hand-over to a fresh session. A note for it, covering this plan and the datastore
  plan, is outside the repo in the sessions' shared notes folder: `ns-engine-handoff-2026-11-26.md`.
- 2026-11-26, 21:20 UTC: **RQ-3 started in two parts, because the PC is short of memory.** The fresh session
  checked the worktree (clean at `0e73ea6`) and the memory: 5.6 GB available of 19.8 GB, against about 5 GB
  for `nsmodels serve --model quality --rerank`. A survey the owner asked for found about 6.5 GB held in the
  Windows kernel's pools, most likely by three orphaned `find.exe` of an exited session of another project;
  they are gone now and the pools did not shrink, so a restart is probably what frees them.
  - Part 1, running now: a builder writes the hybrid arm and every test that needs no service (flag parsing,
    the refusal without a service, the fallback accounting with a test double, the drift test extended), told
    what the entry above lists. nsmodels is not started for it. NOT committed.
  - Part 2, by the session, when memory allows and no build is running: start nsmodels, run
    `ns-app eval-recall --local`, paste the three-arm table with the time per question here, stop nsmodels.
    The hybrid timings are wanted with the service resident in memory, not paged, so about 8 GB available
    before the start is the aim.
  - Checked before the start: no existing test pins `--local` as refused (only `--live`, in
    `recall_eval.rs` and in `app/tests/recall_eval.rs`), so the step should need no change to an existing
    assertion.
- 2026-11-26, 21:55 UTC: **RQ-3 is written and run; NOT committed. It waits on the owner for one test line and
  on a review.** Files: `app/src/recall_eval.rs` (+1479/-50), `app/src/cli.rs` (two lines: the usage comment
  and `run_cmd(&parsed)`). `ns-app eval-recall --local [<ledger>]` adds the arm `hybrid`: the Task tier with
  `[models] enabled` and `[recall] hybrid` on and every other value from the config defaults, one
  `models::encoder` for the arm, the store built with `recall_tuning` and `.with_encoder`, every fact written
  through that store so its vector is stored as the app would. Without `--local` the output is the RQ-2 table
  byte for byte. With `--local` and no service it refuses (exit 2), prints no table and writes no row.
  - **How a fall back to the lexical list shows.** The store gives no signal (all of them end in
    `_ => Ok(lexical)`, `crates/memory-sqlite/src/lib.rs:1560`), so the command watches the encoder's calls:
    an embed with no rerank after it is `stopped-after-embed`; a search whose calls took longer than the
    budget is `over-budget` (a bound: it can count a search that just made it, never miss one that did not);
    a failed or timed-out call stops the whole run; facts without a stored vector are counted. A hybrid
    column with any such question is printed as `hybrid*` with the list, and the ledger row records it.
  - Gates, run again by the session (log `C:/cargo-targets/rq-gates-10.log`): fmt ok for `ns-app` and
    `ns-engine`; clippy `-p ns-app -p ns-engine --all-targets --no-deps -- -D warnings` ok;
    `cargo test -p ns-app -p ns-engine`: **465 passed, 0 failed, 2 ignored** (457 and 1 before). The new
    ignored test `the_three_arms_run_against_the_real_service` passed when run with the service up.
  - **One existing test was edited and waits on the owner's word:** `a_ledger_row_serializes_to_the_known_json`
    got `hybrid: None,` added to its `ArmRow` literal, because the struct has a new optional field; its
    expected JSON and both assertions are unchanged. No other line of an existing test changed.
  - **The run** (nsmodels `serve --model quality --rerank` started by the session at 21:40 UTC and stopped
    after; debug build; nothing else running; 6.7 GB available before the start, the service grew to 3.5 GB).
    The first attempt was refused: the warm-up `/embed` of a just-started service did not answer inside the
    client's 2 s (a first rerank took 8.5 s by hand). After two calls by hand, two runs on one ledger
    (`C:/cargo-targets/rq-run/`, outputs `local-run-2.out` and `local-run-3.out`), 199 s and 197 s:
    ```
    models: http://127.0.0.1:7374 answering /embed (1024-dim) and /rerank
    recall coverage: gold fact keys in the ModelCall manifest (sqlite; routed and task lexical; hybrid = task tier, [recall] hybrid on, bge-m3 at http://127.0.0.1:7374, rerank budget 800 ms; scripted emitter; requests to that address only)
    kind              n    routed      task   hybrid*
    direct           15     15/15     15/15     15/15
    other-wording    12      0/12      0/12      2/12
    word-form        10      0/10      0/10      2/10
    no-diacritics     5       0/5       0/5       1/5
    two-facts        10      7/10      7/10      7/10
    all answerable   52     22/52     22/52     27/52
    unanswerable: 8 questions, no gold, left out of the counts
    routed tier (KeywordRouter::default, all 60 questions): chat 58, deep 1, task 1
    not shown, hybrid: m016 m018 m019 m020 m021 m022 m023 m024 m025 m027 m028 m029 m030 m031 m032 m033 m034 m035 m039 m040 m041 m042 m044 m048 m050
    * hybrid: 51 of 60 questions fell back to the lexical list or could not be shown not to, so the hybrid column mixes hybrid and lexical: (51 ids, every one "over-budget")
      hybrid: pool facts without a vector: 0
    time per question: routed mean 45 ms, max 63 ms · task mean 45 ms, max 67 ms · hybrid mean 2.37 s, max 3.19 s
    hybrid run: 191.69 s in all, 48.91 s of it writing the pool's 303 facts through the encoder (1024-dim vectors)
    ledger: C:/cargo-targets/rq-run/recall-ledger.json · fixture 88f5142c111e2720
    ```
    The second run: hybrid 29/52 (other-wording 3/12, word-form 3/10; now shown m018 and m035), 50 of 60
    over-budget, hybrid mean 2.37 s, max 3.14 s; the lexical arms unchanged at 22/52.
  - **How to read it.** The hybrid column is not a clean hybrid number: on this PC five of six questions ran
    past the shipped 800 ms budget, where the store hands back the lexical list, and the column moved by two
    questions between two runs. What the runs do say: on the Task tier with the shipped defaults and the
    service on this CPU, hybrid recall mostly does not get to answer in time; where it does, it shows facts
    the lexical search misses (5 and 7 more questions, all in the three kinds built to have no lexical hit).
    And 58 of 60 questions still route to Chat, where hybrid never runs. By hand, a warm `/embed` took 0.15 to
    0.19 s and a `/rerank` of ten short texts 0.43 s.
  - **Not verified:** whether `over-budget` over-counts here and by how much (the store's own verdict is
    not visible from outside; a counter in `crates/memory-sqlite` would settle it and is outside this step's
    files, so it is the owner's call); a release build; a run on a PC with more memory or a GPU; whether the
    budget or the debug build's own overhead is what pushes a search past 800 ms. A review by an agent that
    did not write the step is running and looks at exactly this first.
  - **A side finding for the shipped app:** a service that has just started fails the client's first calls
    (2 s timeout, one retry), and the encoder client takes itself out of service after two unreachable calls.
    Whether the app then stays lexical until restarted was not checked.
- 2026-11-26, 22:50 UTC: **The hybrid arm through a hosted encoder (`--remote`): the encoder is committed, the
  arm is written and run and NOT committed.** By a side session, on the owner's words "can you use some cheap
  openrouter embedder?", "dont use local models for this" and, to the plan that session showed him, "yes build
  it". Not a step of this plan as written (section "Out of scope" says the plan only measures): it adds an
  encoder the app can be configured to use, off by default, and one more way to run RQ-3's arm.
  - **Where.** Worktree `C:\Users\Acemagic\ns_engine_rust_v2-remote-encoder`, branch `remote-encoder`, cut from
    `retrieval-eval` at `0e73ea6`; target folder `C:/cargo-targets/re`. Commit `22d8a35`:
    `nsllm::encoder::{RemoteEncoder, RemoteEncoderConfig, EncoderSpend}` (an `nscore::TextEncoder` over the
    provider's `/v1/embeddings` and `/v1/rerank`), `[recall] encoder` ("local" by default, or "remote") and
    `[recall] rerank_model` with `RecallSection::encoder()` and the enum `RecallEncoder`,
    `models::{remote_encoder, recall_encoder}`, and `models::store` taking its encoder from `recall_encoder`.
    Gates on it: fmt ok for `ns-app`; clippy `-p ns-llm -p ns-app --all-targets --no-deps -- -D warnings` ok;
    `cargo test -p ns-llm -p ns-app`: 383 passed, 0 failed, 2 ignored. No existing test line changed.
  - **The arm.** `ns-app eval-recall --remote` (`baai/bge-m3`) and `--remote=voyage` (`mongodb/voyage-4-lite`),
    both with the reranker `mongodb/rerank-2.5-lite`. It is RQ-3's arm with the encoder swapped, so it stands on
    RQ-3's uncommitted files: it was written on a copy of them (taken 22:29 UTC) and waits for RQ-3's commit.
    The change is kept as a patch in the sessions' shared notes folder (`remote-arm-on-rq3-snapshot.patch`,
    beside `remote-encoder-handover-2026-11-26.md`, which says how to finish). With it on the copy: 395 passed,
    0 failed, 4 ignored.
  - **The run** (`--remote=voyage`, debug build, outputs in `C:/cargo-targets/re-run/`):
    ```
    kind              n    routed      task   hybrid*
    direct           15     15/15     15/15     15/15
    other-wording    12      0/12      0/12     11/12
    word-form        10      0/10      0/10     10/10
    no-diacritics     5       0/5       0/5       5/5
    two-facts        10      7/10      7/10      9/10
    all answerable   52     22/52     22/52     50/52
    not shown, hybrid: m021 m050
    * hybrid: 1 of 60 questions fell back to the lexical list or could not be shown not to, so the hybrid column mixes hybrid and lexical: m030 over-budget
    time per question: routed mean 45 ms, max 57 ms · task mean 45 ms, max 58 ms · hybrid mean 2.36 s, max 2.71 s
    hybrid run: 211.72 s in all, 69.59 s of it writing the pool's 303 facts through the encoder (1024-dim vectors)
    hosted encoder: mongodb/voyage-4-lite + mongodb/rerank-2.5-lite; 788 embed and 121 rerank requests answered, 0 failed, 55958 tokens, $0.00111916
    ```
    The `--remote` run with `baai/bge-m3` gave no table: 3 of 304 embedding requests did not answer inside the
    2 s limit while the pool was written, and RQ-3's rule ends the run on a failed call.
  - **How to read it.** This is the first hybrid column that is nearly all hybrid: 59 of 60 questions provably
    took the hybrid path inside the shipped 800 ms budget, and the one counted as over budget (m030) had its
    fact shown. With the Task tier forced, hybrid recall puts the gold fact in the prompt for 50 of 52
    answerable questions against 22 of 52 for the lexical search. It says nothing about replies (RQ-4), and 58
    of 60 questions still route to Chat, where hybrid never runs. The model is not the one `--local` runs.
  - **Found in the shipped search path, not changed.** (1) Every Task-tier turn embeds the five facts it used
    again: `generate_reply` writes each back with `put_fact` to count the use, and `put_fact` embeds on every
    write. The run made 788 embedding requests where 488 were expected, 5 more for each question. (2) Every
    Task-tier turn runs the same hybrid fact search twice (121 rerank requests: 1 check and 2 a question).
    (3) The budget does not stop a slow call; the store reads the clock after the call returns. About 1.3 s of
    the 2.36 s a question took is single-fact embedding (estimated from per-call times, not timed per call). A
    session to plan the fix was proposed to the owner as a card.
  - **The second runs** (22:41 to 22:47 UTC). `--remote=voyage` again: the same 50/52 with the same two
    questions not shown (m021, m050), and this time no fallback at all (`hybrid: no fallback; every question's
    facts came through the hybrid path (60 of 60, no fact without a vector)`), hybrid mean 2.34 s, max 2.78 s,
    788 embed and 121 rerank requests, none failed, $0.00111950. `--remote` with `baai/bge-m3` again stopped
    while writing the pool: 2 of 304 embedding requests did not answer inside 2 s.
  - **Gates on the arm's final files**, on the copy of RQ-3's files (`C:/cargo-targets/re-gates-5.log`): fmt
    ok for `ns-app`; clippy `-p ns-llm -p ns-app --all-targets --no-deps -- -D warnings` ok;
    `cargo test -p ns-llm -p ns-app`: 395 passed, 0 failed, 4 ignored; the ignored
    `the_three_arms_run_against_the_real_provider` passed against OpenRouter.
  - **Not verified:** a release build; reply quality; any embedder but the two named; whether `[recall]
    encoder` with a typo should stop start-up (it is refused by the admin editor's check and not by
    `build_engine`, whose file was outside what the owner approved).
- 2026-11-26, 22:55 UTC: **RQ-3 committed (`aa517fa`), and the `--remote` arm on top of it (`b837277`).**
  - The owner's word on the one edited existing test, asked "May the added `hybrid: None,` line stay in RQ-3's
    existing ledger test, so both can be committed?": "Yes, it may stay".
  - **The review of RQ-3 did not happen.** The reviewer started at 21:55 UTC made 120 read-only calls and was
    cut off when the session's conversation was cleared; it wrote nothing. Before the commit the session read
    the diff itself: every removed line is outside the tests, no assertion went, no `unwrap`, `expect` or
    `panic!` outside the tests, and `hybrid: None,` is the only line added to an existing test. A review of
    the three commits by agents that did not write them is started after this entry; its findings become a
    fix pass with its own commit, as for RQ-2.
  - RQ-3's gates, run again on the committed files (`C:/cargo-targets/rq-gates-11.log`): fmt ok for `ns-app`
    and `ns-engine`; clippy `-p ns-app -p ns-engine --all-targets --no-deps -- -D warnings` ok;
    `cargo test -p ns-app -p ns-engine`: 465 passed, 0 failed, 2 ignored.
  - `remote-encoder` was rebased onto `aa517fa`, so the encoder commit the entry above calls `22d8a35` is now
    **`a71f13e`** (same change), and the arm is `b837277`. Gates on that tip
    (`C:/cargo-targets/re-gates-6.log`): fmt ok for `ns-app`; clippy `-p ns-llm -p ns-app --all-targets
    --no-deps -- -D warnings` ok; `cargo test -p ns-llm -p ns-app`: 395 passed, 0 failed, 4 ignored.
  - Branches now: `retrieval-eval` = RQ-1, RQ-2, RQ-3. `remote-encoder` = `retrieval-eval` plus two commits.
    Neither is merged or pushed; merging either is the owner's call.
- 2026-11-26, 23:20 UTC: **The two reviews, and a fix pass for each.** Reports in the sessions' shared notes
  folder: `review-rq3-and-remote-arm-2026-11-26.md` and `review-remote-encoder-2026-11-26.md`. Neither reviewer
  ran cargo.
  - **A correction to the entry above and to `aa517fa`'s message.** RQ-3 added lines to two existing tests, not
    one: besides `hybrid: None,` it added 52 lines of new assertions to
    `the_eval_engine_matches_the_shipped_defaults`, which the step was told to extend. Nothing in either was
    removed or loosened. The owner was asked about, and answered for, the first only. The check before the
    commit looked for removed lines and not for added ones.
  - **Eval code, `b51ecd8` on `retrieval-eval`** (by a builder; the session read the diff and ran the gates
    again): the must-fix, a hybrid arm that fell back and is gone from the next row is now printed as
    `arm hybrid*: no longer in the row (was 27/52, 51 of 60 questions fell back).`; `Fallback::MissedSearch`
    for a turn that shows fewer query embeddings than its two searches (a store read error on the first search
    was invisible to `classify`); a test that pins where the budget window opens. Four tests added, none
    edited. Gates (`C:/cargo-targets/rq-gates-12.log`): fmt ok for `ns-app` and `ns-engine`, clippy ok,
    `cargo test -p ns-app -p ns-engine` 469 passed, 0 failed, 2 ignored. Not taken: a test of the `--remote`
    refusal through the whole command, a golden test of the output with no flag.
  - **Encoder, `e1f3d16` on `remote-encoder`**: the must-fix was confirmed against the provider first (HTTP
    400 for a whole request when one text is empty, on `/v1/embeddings` and on `/v1/rerank`; 64 texts took 0.6
    to 1.95 s against a 2 s limit). An empty passage is embedded as one space, an empty question is not sent,
    empty documents are left out of a rerank, texts are cut at 6,000 characters, and a batch gets `timeout_ms`
    again for every 8 texts. The pause after two failures is kept per endpoint and as one state behind a lock;
    HTTP 200 with an error body or the wrong shape is a failed call; one line on stderr when an endpoint is
    paused. **`models::recall_encoder` builds the hosted encoder only with `[recall] hybrid = true`**: a store
    with an encoder embeds every fact, user message, reply and session digest whether or not a search reads
    the vectors, and the docs had named only the facts and the questions. Gates before the rebase
    (`C:/cargo-targets/re-gates-7.log`): fmt ok, clippy ok, `cargo test -p ns-llm -p ns-app` 408 passed, 0
    failed, 4 ignored.
  - `remote-encoder` was rebased onto `b51ecd8` without conflict. Its commits are now **`e8b45a4`** (the
    encoder; earlier `a71f13e`, before that `22d8a35`), **`b9e7159`** (the arm; earlier `b837277`) and
    **`e1f3d16`** (the encoder's review fixes).
  - **On the rebased tip `e1f3d16`** (`C:/cargo-targets/re-gates-8.log`): fmt ok for `ns-app`; clippy
    `-p ns-llm -p ns-app --all-targets --no-deps -- -D warnings` ok; `cargo test -p ns-llm -p ns-app`: 412
    passed, 0 failed, 4 ignored; both ignored live tests passed against OpenRouter. A third full
    `--remote=voyage` run on the changed encoder (`C:/cargo-targets/re-run/remote-voyage-3.out`): 50/52 again,
    `hybrid: no fallback; every question's facts came through the hybrid path (60 of 60, no fact without a
    vector)`, `unchanged since the previous row`, hybrid mean 2.37 s, 788 embed and 121 rerank requests, none
    failed, $0.00111966.
  - **Left open by the reviews, for the owner:** a bad `[recall] encoder` value still starts (one line in
    `app/src/factory.rs`); the store's backfill still stops for good on any batch that fails every time, for a
    reason this client cannot remove (the fix is in `crates/memory-sqlite`); changing `embed_model` leaves the
    old vectors in the table; a slow provider holds a turn for up to two request limits.
  - A builder's mistake to clear: it wrote an empty, untracked file `app/src/recall_eval.rs` into the main
    checkout (a relative path resolved against the wrong folder). Its delete was blocked and the session did
    not delete it on its behalf; the owner was told.
- 2026-11-30. **The owner's answers, in the architecture-cleanup session.** (1) RQ-4: build `--live` and
  `--score`, then run only the five-question smoke (`--first 5`) with the emitter the shop bot ships with; report the
  tokens, the projected cost of all 60 and the five questions with their replies, and stop for his yes before the
  full pass (approval 3 is given for the smoke only; Q1, Q2 and Q4 stay open for the full pass). (2) This plan is
  committed on `retrieval-eval`; the untracked copy in the main checkout was removed. (3) Since 30 Nov `main` has
  one gate, `node scripts/verify.mjs`, and denies `unwrap`, `expect`, `panic` and `unsafe`; this branch is brought
  up to `main` and under that gate before RQ-4. The empty `app/src/recall_eval.rs` in the main checkout (the
  builder's mistake noted above) is still there; it blocks merging this branch into `main` until it is deleted.
- 2026-11-30. **The eval brought under `main`'s recall-cost fixes (RC-2, RC-3).** After the merge of `main`
  (`2524320`) verify failed in `app/src/recall_eval.rs` for two reasons. (1) RC-2: the store answers a turn's second
  identical fact search from its memo, so the encoder sees one `/embed` and one `/rerank` a turn, not two; the
  owner's decision (30 Nov): expect 1 (`SEARCHES_PER_TURN = 1`) and retire the `missed-search` fallback and its
  test. (2) RC-3: `within` stops waiting for an encoder call at the search's budget without cancelling it, and the
  eval's `Observed` logged a call only when it answered, so a slow rerank was missing from its question's window
  (`a_slow_rerank_is_a_counted_fallback` got `stopped-after-embed`) and landed in the next question's. `Observed`
  now records a call when it starts (`Answer::Pending`, no end) and completes it in place; `classify` reads a call
  still pending at the turn's end, or still running when the next call starts, as `over-budget`; a rerank right
  after a rerank is a search whose query vector came from the memo (judged on its own rerank, not `unexpected`);
  a call starting while a passage embed or the same search's query embed still runs stays `unexpected`. Five new
  `classify` tests and one `Observed` test; no existing assertion changed. Verify: all steps passed, 1095 tests
  passed, 0 failed, 2 ignored.
- 2026-11-30. **RQ-4 built, not yet run live** (`3603fab`). `ns-app eval-recall --live --config <file> [--out <dir>]
  [--first N]` builds one engine per question with `factory::build_engine` (`Mode::Cli`, request ceiling 30, which
  also keeps the idle evolution pass off) over a fresh copy of the seeded pool, facts in the `global` scope; it runs
  the prior turns and the question and writes `<out>/<id>.json` (reply, the question turn's events, tokens of every
  turn), then prints the token sum and its projection to all 60. `--score [<dir>] [--verdicts <file>]` is offline:
  shown = every gold key (need any/all, union over the turn) in a `ModelCall` manifest or on an exact
  `from memory, <key> is ` tool-result line; verdict = the verdicts file, else `auto_right`. **Verdicts file format:**
  `[verdict]`, then `<id> = "right" | "wrong" | "abstained"`; for an unanswerable question `abstained` (or `right`)
  means it declined and `wrong` that it answered; a verdict for a question not recorded is refused. Undecided
  replies are listed under `to_read`, and the report says INCOMPLETE and gives no lean. Acceptance met: a test scores
  made-up recorded files twice and gets the same bytes. Not done: the `--first 5` smoke and its table (the lead
  session runs the smoke). Seen while testing, for the owner: since RC-2 a turn's one search is judged on a window
  that closes at the turn's end (`classify`, pinned by `classify_names_each_fallback`), so on a loaded PC the two
  clean-encoder hybrid tests (`a_working_encoder_gives_a_clean_hybrid_arm`, `facts_without_a_vector_are_counted`)
  flake with `over-budget` when a turn takes over 800 ms. Under RC-3 the store's last budget check is the rerank's
  own end, so the window could close there, but that changes an existing assertion and waits on the owner. Also
  accepted with a `shortcut:` comment on `Observed::failure_since`: a call the store gave up on that fails after its
  question's check is seen by no check. Verify on `3603fab`: all steps passed, 1101 passed, 0 failed, 2 ignored.
- 2026-12-01. **Paused at the owner's word after RQ-4.** The builder was cut off by the usage limit after its last
  commit (`c8b9ab0`) and before its report; its commits were checked against its log entry above, without building:
  only `app/src/cli.rs`, `app/src/recall_eval.rs` and this plan changed; the assertions removed are the owner-approved
  `missed-search` retirement (RC-2) and nothing else; `a_slow_rerank_is_a_counted_fallback` is unchanged; its verify on
  `3603fab` passed (1101 passed, 0 failed, 2 ignored). Not done yet, in this order when work resumes: (1) a review of
  `5053d0c` and `3603fab` by an agent that did not write them; (2) the five-question smoke (`--first 5`) and its table,
  then the owner's yes for the full paid pass; (3) bring `remote-encoder` up to date with this branch (it is behind
  since `2524320`); (4) the `docs/plans/README.md` row in the main checkout. Waiting on the owner: the over-budget
  window that flakes on a loaded PC (RQ-4 log entry above), since closing it at the rerank's end changes an existing
  assertion.
- 2026-12-01. **RQ-4 reviewed and the review applied** (`045397f`). The review of `5053d0c` and `3603fab` found the RC-3
  log and `classify` sound and one must-fix: a `recall` result is one line with entries joined by `"; "`
  (`recall_outcome`), so `shown_keys`, which matched only at a line's start, saw the first fact only and would score a
  wrong reply on a two-facts question as a search miss (`miss-answered`) instead of `wrong-with-evidence`, pushing the
  D6 lean toward "search". Fixed: an entry counts at the summary's start, a line's start or after `"; "` (not a split
  on `"; "`, since a value may hold it); new tests use the engine's real format with the gold second, directly and
  through `--score`. Also fixed: `--live` resolves the config as the terminal does (`tenant::load_set`, then
  `serve::one_tenant`, so a `tenants/<id>.toml` overlay applies); it refuses to run unless the config's folder is the
  current folder (relative `learned.toml`, secrets read from `.`); it refuses hybrid recall on (`[models] enabled` and
  `[recall] hybrid`), since the seeded facts have no vectors and the run would silently be lexical; it refuses HTTP
  tools, a `[pointer]` desktop or `NS_POINTER_ADDR` (D3: made-up questions must not reach a real shop or machine);
  with `--first N` the projection names the question kinds it rests on (the shipped first five are all `direct`); and
  a new test covers a call that fails after its window closed (seen by no later check, the `failure_since`
  `shortcut:`), since the existing late-answer test checks an immediate failure. Left: finding 8, `std::fs` inside
  async in `record_live`, the same pattern as RQ-2's `copy_pool`. Not done: scripting a `recall` action in the scripted
  `--live` test (the review's optional extra). Verify on `045397f`: all steps passed, 1109 passed, 0 failed, 2 ignored;
  two earlier runs while another session was building failed only the two known hybrid over-budget flakes, which
  passed alone.
- 2026-12-01. **`remote-encoder` brought up to `retrieval-eval`** (`1a1246b`: main's guardrails harness, RC-2 and RC-3,
  RQ-4 and its review). Three conflicts, each two additions side by side (`cli.rs`'s comment, `parse_args`, the test
  module), resolved by keeping both. One change the merge needed: `--live` refused hybrid recall only with `[models]`,
  but on this branch the hosted encoder (`[recall] encoder = "remote"`) turns it on without `[models]`; `--live`
  now refuses both, with a new test. Every assertion missing from this branch's side is one `retrieval-eval` removed
  itself (checked line by line). Verify on the merge: all steps passed in 157s.
- 2026-12-01. **RQ-4's five-question smoke, on the owner's "use jev"**: OpenRouter's `typesafe/jev-router` (it picks
  a model per request; the engine records the model it asked for, so which model answered is not known). Config:
  only `[llm] provider = "openrouter"` and `[llm.emitter] model`, no tools, no persona, no hybrid, in
  `eval-runs/smoke-jev/` (ignored by git). With `OPENROUTER_API_KEY` unset it stopped at startup naming the variable
  and wrote nothing. Live: m001 to m005 (all `direct`), one model call each; 3,367 prompt + 760 completion tokens;
  projected to all 60: about 40,404 + 9,120 (from direct questions only). Spend read from the key before and after:
  $0.0284 (other use of the same key in those minutes would be counted too), so about $0.34 for 60 at this rate.
  The earlier estimate of 1.1 million input tokens assumed the shop bot's full prompt; this config's prompt is about
  650 tokens. Score: all five shown; m002 to m005 right; m001 ("Objednávku 2231 jsme odeslali 12. března kurýrem
  DoDveří.", gold `odesláno 12. 3. kurýrem DoDveří`) is under `to_read`, because the month is spelled out; its
  verdict is the owner's. Next: that verdict, then the owner's yes for the full pass (Q1, Q4).
- 2026-12-01. **RQ-4's full pass, on the owner's "yes do the 60 question pass, cap the spend on 2 dollars"** (Q1
  answered: now; the model is Jev Router as in the smoke). Same config and binary as the smoke (`045397f`, the
  verify build), in `eval-runs/full-jev/` (ignored by git). The cap was kept by a watcher
  (`eval-runs/tools/spend-cap.mjs`) that read the key's usage every 5 s and would have killed the run at $1.90.
  Live: all 60 questions, one model call each, 37,975 prompt + 16,415 completion tokens; spend read from the key
  after 30 s to settle: $0.3606 (other use of the key in those minutes would count too). Score without verdicts:
  21 right, 1 right-unshown, 38 under `to_read`, so INCOMPLETE. m001 this time said "12. 3." and scored right.
  **Draft verdicts by the session, not yet confirmed by the owner** (`eval-runs/full-jev/draft-verdicts.toml`, 39
  entries): every reply that declines is `abstained`; m027 `wrong` (gave opening hours 9 to 17, gold is weekdays
  8 to 12); m044 `wrong` (the tracking number is right, but the carrier is "not available", and the question needs
  both); m051 `right` (4,600 CZK, where the comma is not in the answer list); m041 `abstained` overriding the
  automatic right, because its refusal contains "případně", which contains the answer string "pád" (the overcount
  risk of section 8, seen for real). Scored with the draft: right 22, miss-abstained 28, miss-answered 2,
  rightly-abstained 8 (all 8 unanswerable questions declined), made-up 0, wrong-with-evidence 0; errors 30:
  routing 0 (95% 0 to 11%), search 30 (89 to 100%), reply 0 (0 to 11%); **lean: search**. Every miss is a question
  that is not `direct` and whose gold the lexical search did not show; when the fact was shown, the reply was right
  every time (22 of 22, with m051). This matches RQ-2's 22/52 lexical coverage. Not done: the owner's
  confirmation of the draft verdicts (m044 is the arguable one), then RQ-6 (read the table, write the next work
  into the plans it changes). Seen, not changed: substring answer matching overcounts (m041); a word-boundary match
  would stop it, but that changes how `--score` decides, which is the owner's call.
- 2026-12-01. **The owner's verdicts.** Smoke m001: "right" (`eval-runs/smoke-jev/verdicts.toml`; the smoke
  then scores 5 right, 0 errors). Full pass: the draft verdicts accepted as they are
  (`eval-runs/full-jev/verdicts.toml`); scored again with them, the table is the draft's: 30 errors, all search,
  **lean: search**. RQ-4's acceptance is met. Next: RQ-6.
- 2026-12-02. **Merged into main** with `remote-encoder` (the hosted encoder, `[recall] encoder = "remote"`), on the
  owner's "merge them". The only conflict was this Log, where both branches had added entries; they are kept in
  date order.
- 2026-12-02. **RQ-6, first reading (memory questions only).** D6 applied to RQ-4's table with the owner's verdicts:
  30 errors (at least 10, so the split counts). Search 30 of 30 (95% interval 89% to 100%), routing 0, reply 0, so
  the **lean is search**. Every miss is a question that is not `direct` and whose gold fact the lexical search did
  not show. When the fact was shown, the reply was right 22 of 22. The search that missed is fact recall
  (`memory-sqlite`'s lexical ranking, which does not fold diacritics), not the product catalogue. So the plan this
  reading changes is recall, not the datastore plan that RQ-6 names (that one goes with RQ-5's product questions).
  RQ-3's hosted hybrid arm (`--remote=voyage`) showed the gold fact for 50 of 52 questions, against 22 of 52 for
  lexical. Next work, for the owner to pick (nothing started):
  (a) the live pass again with hosted hybrid recall on. `--live` refuses hybrid today, because the seeded facts have
  no vectors, so the seeding has to embed them first.
  (b) diacritics and word-form folding in the lexical ranking.
  (c) both.
  RQ-6 is read again after RQ-5.
- 2026-12-07. **RQ-6(b) built: diacritic folding in the lexical fact ranking.** The owner delegated the RQ-6 pick
  to a Fable review, which chose (b) alone: it is the only measured defect on the Chat-tier path most turns take,
  and it costs nothing to check. (a) as written would pay for hybrid on a tier that never runs it (58 of 60
  questions route to Chat). Branch `rq6-folding`: `nscore::lexical_rank` folds both the question tokens and the
  fact's key and value with `fold_diacritics` before matching; facts are returned as stored; `query_tokens`
  (grounding, FTS) is untouched. New tests: `lexical_rank_matches_across_diacritics`,
  `a_fact_the_folded_query_misses_is_still_not_admitted_by_activation` (ns-core),
  `search_facts_matches_across_diacritics` (ns-memory-sqlite). With the owner's yes the same day,
  `each_kind_has_its_lexical_property` computes its `raw` from `unfolded_hit`, the match as it was before
  (lowercase substring, diacritics kept), so its assertions still say what each kind is; no assertion line changed.
  `ns-app eval-recall` (free, no network), against the 26 Nov table:
  ```
  kind              n    before    after
  direct           15     15/15    15/15
  other-wording    12      0/12     0/12
  word-form        10      0/10     0/10
  no-diacritics     5       0/5      5/5
  two-facts        10      7/10     7/10
  all answerable   52     22/52    27/52
  ```
  Routed and task arms are equal (chat 58, deep 1, task 1). Left: word-form misses (10) need `stem_match` in the
  ranking, a possible second commit kept only if this table shows no regression; other-wording misses (12) need
  hybrid, whose real question is whether a Chat-tier turn may pay an embed call (owner).
