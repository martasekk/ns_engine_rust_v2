# Classifier router: decide the kind of turn with a typed-decision model (Jev) instead of cue words

**Date:** 2026-11-26. **State:** planned; not reviewed; JR-1 done (`3256877`, merged into `main` as `4998925` on
27 Nov); JR-2 onwards wait on the approvals in section 5. Committed on branch `architecture-cleanup` on 30 Nov, merged into main 2 Dec. Since then, flow switching (`2026-12-02-flow-switching.md`, FS-4) built a Jev client (`crates/llm/src/decide.rs`) and a recorded classifier decision on main; JR-2 onwards should build on those rather than add a second client.
**Base:** `main` at `cbdc0ae`. **Rules:** `~/.claude/CLAUDE.md`, `~/.claude/rules/rust.md`.
**Step ids:** `JR-<n>`. **Branch for the work:** `classifier-router` (commit per step after its gates pass; no push).
**Related:** `2026-11-26-public-datastore.md` (its DS-7 router workaround ends when JR-7 lands).

Today a turn's tier is chosen by word lists (`crates/engine/src/router.rs:247-303`). A message with no cue word is
routed to the Chat tier, which carries no tools, so a customer asking "Máte červené boty?" is never offered a search
tool. This plan replaces the word lists with one question to a typed-decision model: which kind of turn is this?

Done means: with the classifier on, the labelled Czech route set (JR-1) is routed better than the keyword router
routes it, a recorded session replays byte for byte without calling the classifier, and every step below is `done`
with its gates green.

Out of scope:
- Replacing the emitter. Jev returns probabilities over options the caller wrote; it cannot write a tool's
  arguments or a reply. "The classifier picks the tool and the engine fills in the query" is listed under
  "Not scheduled" and is only worth planning once this plan has live numbers.
- Changing what a tier means (`crates/core/src/router.rs:22-83`), the emitter's instructions, or the guards.
- Removing the keyword router. It stays as `kind = "keyword"`, the default, unchanged.

**Not verified:** nothing here was built or run. Jev facts are from a web read on 2026-11-26. Its price ($0.042 per
million input tokens), rate limit and latency (70 to 500 ms) come from third parties only. No source says whether
Jev, Laya or Kev handle Czech, and no data-retention terms were found. Sources disagree on the endpoint path and on
the context limit. JR-2 measures Czech accuracy and latency before any Rust is written.

## 1. What Jev is

A hosted model (TypeSafe; also listed on OpenRouter as `typesafe/jev-1.14`) that answers typed questions about a
piece of text in one pass: `choice` among option keys, `score` on ordered levels, `noul` for yes or no. The answer
is a probability per option. Nothing is generated. Laya and Kev are open-source models served locally over the same
protocol, so the client is not tied to one vendor. `graph_engine` already has a client for it
(`crates/model-router/src/systemone.rs`, 412 lines, tied to its own domain types); its request shape and its rule
for rounded probabilities are what JR-6 ports.

## 2. Decisions

| # | Decision | Why |
|---|---|---|
| D1 | The classifier's answer is **recorded as an event**; the route is a **pure function** of that event and the turn's own facts | The router is pure today so that a replayed session routes the same way (`router.rs:3-6`). A model call cannot be pure, but its recorded answer can be replayed, which is how tool calls already work (`run.rs:68-69`) |
| D2 | Low confidence, an error or a timeout routes to **Task with every tool** | The classifier always returns one of the options, even a wrong one. Failing open costs tokens; failing closed costs the answer. This is also the direct answer to "too little freedom" |
| D3 | A pending confirmation still routes to Task **without a call** | "Yes" carries no content, and routing it to Chat would strand the staged action (`router.rs:250-260`) |
| D4 | The classes are **configuration**: key, description, tier, which tools | Companies differ in what they offer; the descriptions are the prompt, and the evolution pass can later propose changes to data but not to code |
| D5 | One attempt, **1.5 s** limit, no retry | A routing call sits in front of every reply. A slow classifier must cost at most its timeout |
| D6 | The call is counted like any model call (a `ModelCall` event through the turn's usage sink) | The request cap and the cost report read `ModelCall` (`turn/accounting.rs:48-71`); an uncounted call would hide spend |
| D7 | The client lives in `crates/llm` on the existing `HttpTransport` | No new dependency; tests run against the scripted transport that already exists (`crates/llm/src/transport.rs:22`) |
| D8 | Probabilities are stored as integers (per mille) in a `BTreeMap` | The event is hashed into the chain; floats and unordered maps make hashes and replay diffs fragile |

Default classes (a company may replace them):

| Key | Description sent to the classifier | Tier | Tools |
|---|---|---|---|
| `chat` | Greeting, thanks, small talk, or a question answered by this conversation alone | Chat | none |
| `lookup` | Needs information about the company: products, prices, availability, people, opening hours, policies | Task | tools without side effects |
| `recall` | Refers to something said earlier that is not in the recent messages | Deep | all |
| `act` | Asks for something to be done or changed: an order, a booking, a message, a desktop action | Task | all |

Fallback when no class reaches `min_confidence` (default 0.6, set from JR-2's numbers): Task, all tools.

What the classifier is shown: the current message (first 1,000 characters) and the two turns before it (user text
and reply, 300 characters each), built from the event log only, never from the store.

Assumed sizes: classes <= 16; state <= 2,000 characters; one classifier call per turn.

## 3. Where it touches the engine

- `Router` is a synchronous trait (`router.rs:44-46`) with one implementation, `KeywordRouter`, also built in
  `crates/testkit/src/eval.rs:1203,1218`. This plan leaves the trait and that implementation as they are.
- `route_turn` (`crates/engine/src/turn/routing.rs:11`) is called once per turn at `turn/run.rs:52`, after
  `UserSaid` is appended. It becomes `async` and gains the classifier path.
- `EventKind` (`crates/core/src/event.rs:15`) has 18 variants and none for routing. A new `Routed` variant means
  every exhaustive `match` on it must be visited; the compiler lists them. Known ones: `fold`
  (`engine/src/state.rs`), `normalize_kind` (`engine/src/replay.rs:55`), the FTS text codec
  (`memory-sqlite/src/lib.rs:125`).
- Replay drives a scripted emitter from recorded proposals (`engine/src/replay.rs:1-5`). It needs the same for
  recorded routes.
- Model roles are `Emitter` and `Summarizer` (`app/src/config.rs`, `enum Role`). The classifier is configured in
  its own section, not as a third chat role: it speaks a different protocol.
- Collisions: rules-rebuild's restructuring of `run_turn` (its finding F4) edits the same region of `run.rs`;
  whichever lands second rebases. The tool array stays fixed for the whole turn, as prompt caching needs.

## 4. The contract

```rust
// crates/core/src/router.rs (additions)
pub struct RouteClass { pub key: String, pub description: String, pub tier: Tier, pub tools: ToolScope }
pub enum ToolScope { None, Pure, All, Named(Vec<String>) }
pub struct Permille(u16);                                   // 0..=1000, checked on construction
pub struct Classification { pub probabilities: BTreeMap<String, Permille> }  // keys == class keys, sum 1000 +/- 5
pub enum RoutedBy { Rule, Classifier, Fallback }            // Rule = pending confirmation; Fallback = D2

#[async_trait]
pub trait TurnClassifier: Send + Sync {
    async fn classify(&self, req: &ClassifyRequest<'_>) -> Result<Classification, ClassifyError>;
}

// crates/core/src/event.rs
EventKind::Routed { class: Option<String>, tier: Tier, by: RoutedBy,
                    probabilities: BTreeMap<String, Permille>, reason: Option<String> }
```

`ClassifyRequest` carries the state text, the classes and the turn's usage sink. `ClassifyError` is the typed error
of the call: `Timeout`, `Unavailable`, `Refused` (4xx), `Malformed` (an answer that fails the checks in JR-6).

## 5. Approvals needed before any code

1. New public items in `ns-core`: `RouteClass`, `ToolScope`, `Permille`, `Classification`, `RoutedBy`,
   `ClassifyRequest`, `ClassifyError`, the trait `TurnClassifier`, and the event variant `EventKind::Routed`.
2. A new event kind in the persisted log. Old logs stay readable; a binary built before this plan cannot read a
   log that contains `Routed`. No table or column changes.
3. Sending text to a hosted classifier. JR-2 sends only messages written for the test. Production use is Q1.
4. A key for the JR-2 check: a TypeSafe key or the existing OpenRouter key (Q2).
5. No new dependency.

## 6. Steps

Gates for every step that changes Rust (slot dir under `cargo-targets\`, at most two builds at once):
`cargo fmt -p <crate> -- --check`; `cargo clippy -p <crate> --all-targets --target-dir <slot> -j 8 -- -D warnings`;
`cargo test -p <crate> --target-dir <slot> -j 8`. Workspace clippy is known red on `ns-core` until rules-rebuild
RR-0b; a step that touches `ns-core` must not add a warning to that count (record before and after).

### JR-1. A labelled route set and the keyword baseline
Depends on: nothing. Files: `crates/testkit/fixtures/routes.toml`, one test in `crates/testkit`.
100 customer messages with the class a person would give them, written before any classifier is tried: 80 Czech,
20 English; 25 per class; 20 of them depend on the turn before ("a tu modrou?"). The test routes each with
`KeywordRouter::default()` and prints the confusion matrix at tier level. It asserts nothing about accuracy; it
exists to give the number JR-2 and JR-8 are compared with.
Acceptance: the fixture parses, the test runs, the matrix is pasted into this file.

### JR-2. Does the classifier route Czech correctly? (no Rust)
Depends on: JR-1, approvals 3 and 4.
A throwaway Node script (not committed) sends each JR-1 message with the default classes and records the
probabilities and the time taken. Repeat against a local Laya or Kev server if one is installed.
Acceptance, at a threshold that keeps at least 80 of the 100 messages above it:
- at least 95% of the confident decisions name the right tier;
- at most 1 confident decision sends a `lookup` or `act` message to `chat` (the costly error: the bot answers
  without looking anything up);
- 95% of calls finish within 800 ms;
- better than the JR-1 baseline on tier accuracy.
Below that, stop and ask. The alternatives are a local model, or keeping the keyword router and always carrying
the search tools. The chosen threshold becomes D2's default.

### JR-3. Contract types and the `Routed` event
Depends on: JR-2 passing, approvals 1 and 2. Files: `crates/core/src/{router.rs,event.rs}`, plus each exhaustive
`match` the compiler names (section 3).
`Permille::new` rejects values above 1000. `Classification::new` rejects a key set that differs from the classes
and a sum further than 5 from 1000. `Routed` is behavioural in replay's `normalize` (tier, class, `by`), and is
searchable by nothing in the FTS codec.
Acceptance: a golden JSON test for `Routed`; an existing recorded log still verifies its hash chain and replays
unchanged; constructor tests for the rejected cases.

### JR-4. The pure mapping and the engine path
Depends on: JR-3. Files: `crates/engine/src/{router.rs,script.rs,turn/routing.rs,turn/run.rs,turn/config.rs}`.
`route_from(classes, classification, min_confidence, tools) -> Route` is pure. `route_turn` becomes async: a
pending confirmation routes by rule; otherwise the classifier is asked and the route computed; an error or a
low-confidence answer takes the fallback. Every path appends exactly one `Routed`. `ToolScope::Pure` selects tools
whose spec is `SideEffect::Pure`, in registration order. A scripted classifier double goes in `script.rs`.
With no classifier configured, nothing changes and no `Routed` is written: existing logs, fixtures and replays
stay byte-identical.
Acceptance: table tests for the mapping (exactly at the threshold, a tie, an unknown key, each `ToolScope`);
turn-loop tests that a pending confirmation makes no classifier call, that a classifier error falls back to Task
with all tools, and that a `lookup` turn's tool array holds only side-effect-free tools; a test that the selected
tools are a subsequence of the registered ones; the whole existing `ns-engine` suite green with the same count.

### JR-5. Replay
Depends on: JR-4. Files: `crates/engine/src/replay.rs`, the replay call sites in `crates/evolution`.
A replay classifier hands back the recorded `Routed` answers in order and fails the replay if asked for one that
was not recorded.
Acceptance: record a session with the scripted classifier, replay it, no divergence and no classifier call other
than the replayed ones; every existing replay fixture still passes; `cargo test -p ns-evolution` same count.

### JR-6. The typed-decision client
Depends on: JR-3. Files: `crates/llm/src/decide.rs`, `crates/llm/src/lib.rs`.
One `choice` question per call over `HttpTransport`: `{"state", "model", "questions": {"route": {"type": "choice",
"instructions", "criteria": {key: description}}}}`. The full URL is configuration, because sources disagree on the
path. Answer checks: exactly one answer, every class key present and no other, every value finite and in 0..=1;
a sum within `N * 0.005` of 1 is renormalised (servers round), anything further is `Malformed`. One attempt,
1.5 s. Usage goes to the turn's sink so that the call becomes one `ModelCall`.
Acceptance: a golden request test; parsing tests for a 2-decimal rounded answer, a missing key, an extra key, a
NaN, a sum of 0.9; a timeout test; a test that exactly one usage record is written.

### JR-7. Configuration, wiring, documentation
Depends on: JR-5, JR-6. Files: `app/src/{config.rs,factory.rs}`, `config.example.toml`, `docs/providers.md`.
`[router] kind = "keyword" | "classifier"` (default keyword), `min_confidence`, optional `[[router.class]]`
entries, and `[router.classifier]` with `url`, `model`, `api_key_env`, `timeout_ms`. A missing key is a startup
error naming the variable. A class naming an unknown tool is a startup error. The datastore plan's router warning
(DS-7) is dropped for `kind = "classifier"`.
Acceptance: config tests (defaults, a custom class, both kinds, each startup error); a factory test that the
classifier is built only when asked for.

### JR-8. End to end, live
Depends on: JR-7, Q1, Q3.
Twenty JR-1 messages through the REPL with the real classifier and a real model. Record per message the route,
whether it fell back, the time the classifier added, and the requests the turn made; compare with the same twenty
under `kind = "keyword"`.
Acceptance: the numbers are in this file, and no `lookup` message was answered without a search being offered.

### Not scheduled
- **The classifier picks the tool.** One option per tool; for a search tool the engine passes the customer's
  message as the query, which saves the first emitter call on a lookup turn. Needs JR-8's numbers first.
- More questions in the same call (language, "wants a person") once there is a use for the answers.
- Feeding misroutes to the evolution pass (a `chat` route followed by a flagged reply or a correction).

## 7. Open questions

- **Q1.** In production, may customer messages go to hosted Jev, or must the classifier run locally (Laya, Kev)?
  No retention terms were found for the hosted service. **Answered by the owner 7 Dec:** yes, once Jev's data-retention terms are
  read and found acceptable (the same decision as flow switching's D4); the lookup is pending.
- **Q2.** Which key for JR-2: TypeSafe directly, or OpenRouter?
- **Q3.** Which model provider replaces Ollama for JR-8's replies? (the datastore plan asks the same, its Q3) **Answered by the owner 7 Dec:**
  OpenRouter with `anthropic/claude-haiku-5.5`.
- **Q4.** Should a company be able to turn the classifier off for itself, or is it one setting per process?

## 8. Risks

| Risk | What limits it |
|---|---|
| Czech is classified badly | JR-2 measures it before any Rust; the keyword router stays the default |
| A confident wrong `chat` hides the search tool | JR-2's second criterion; D2's threshold; the `lookup` description is deliberately broad |
| The classifier is slow or down | D5: one attempt, 1.5 s, then every tool is offered |
| Replays diverge | D1 and JR-5: the answer is recorded and replayed, never re-asked |
| Spend is hidden | D6: one `ModelCall` per classification, counted by the request cap |
| Customer text leaves the machine | Q1; the protocol is served by local models too, with no client change |
| The vendor changes the protocol or price | The URL, model and classes are configuration; `kind = "keyword"` is one line away |

## Log

(each step's gate output and measurements go here the day it lands)

- 2026-11-26: **the owner's word on the classifier.** In the session that measured recall, told that 58 of 60
  labelled questions route to Chat, the owner wrote: "for the rounting i want jev". Read as: the classifier is
  hosted Jev, not a local Laya or Kev. Not covered by those words: approvals 1 and 2 (public items in `ns-core`,
  the new event kind), which key JR-2 uses (approval 4, Q2), Q1 (customer text to hosted Jev in production), Q3
  and Q4. Nothing is started. A session for JR-1 and JR-2 was proposed to the owner as a card and waits for his
  click; JR-2's first hosted call still asks him first.
- 2026-11-27. **JR-1 done** (`3256877`, merged into `main` as `4998925`): `fixtures/routes.toml` (100 made-up
  messages, 80 cs and 20 en, 25 per class) and `tests/route_baseline.rs` in `ns-testkit`, which routes them with
  `KeywordRouter::default()` and prints the confusion matrix (`cargo test -p ns-testkit --test route_baseline --
  --nocapture`). This entry was added on 30 Nov; the session that built JR-1 did not record it here.
- 2026-11-30. The plan is committed on `architecture-cleanup` (owner's word), the untracked copy in the main
  checkout removed. Since 30 Nov `main` has one gate, `node scripts/verify.mjs`; steps from JR-3 on use it instead
  of the per-crate gates written above.
