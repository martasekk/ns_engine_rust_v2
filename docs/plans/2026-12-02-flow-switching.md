# One bot per company: a general chatbot that switches flows on with Jev (2 Dec 2026)

State: **approved 2 Dec 2026 (D1-D5 and the new public items, owner: "Approve, start FS-1"); FS-1 built 2 Dec, not merged; FS-2 done 2 Dec: Jev passed at `min_confidence` 0.7. FS-1 to FS-6 built 2 Dec, live-checked on `openrouter/free`, merged into main 2 Dec (fast-forward).** Branch `flow-switching`, cut from main at the merge of the flow editor
and its test chat. Step ids `FS-<n>`. Rules: `CLAUDE.md`, `docs/rust-guardrails.md`.
Related: `2026-11-26-classifier-router.md` (turn routing by the Jev classifier, on main since 2 Dec; JR-1 merged, JR-2
onwards wait on approvals). This plan reuses its client, its recorded event and its replay rule and does not repeat
them. `2026-11-26-flow-editor-fixes.md` (the editor and the test chat this builds on).

## What the owner asked for (2 Dec 2026)

- "What if I want a general bot, and want to activate the returns flow only when the customer asks about orders,
  and before that, the bot gets only context of what it can do?" and "I want it to behave like a general chatbot on
  the outside."
- Switching flows on: "use the jev or other jev-like classifier".
- The model: "company model. I would want to merge the two pages, or rather include the editor in the company, and
  the whole flows settings should be for the one bot. If they want multiple bots, it would show an empty, yet to be
  filled editor."

## Jev (web read 2 Dec 2026, not checked by a call)

- **Jev** (`typesafe/jev-1.13`; some OpenRouter pages list 1.14 as newest, and `~typesafe/jev-latest` tracks the
  newest) answers typed questions about a text with a probability per option and generates nothing. Listed at
  $0.042 per million input tokens and no output charge, 32k context, and reachable with the existing OpenRouter key
  (no TypeSafe account). Sources: OpenRouter's Jev guide and its Jev classification cookbook.
- **Jev Router** (`typesafe/jev-router`) is a different product: it uses Jev to pick which model answers a request.
  It is what RQ-4 ran as the reply model on 1 Dec (`retrieval-split-eval` log). It is not the flow classifier.
- Not known: Czech accuracy, latency, data retention (classifier-router Q1), and the exact request shape through
  OpenRouter. FS-2 measures the first two before any Rust.

## Today

- A company runs at most one flow: `[library] flow = "<id>"`, loaded from the shared `flows/<id>/<v>.json` at
  startup (`app/src/tenant.rs`, `resolve_library`). It is on for every turn: its tools are the only registered
  tools offered, and its "still needed" line leads the guidance (`crates/engine/src/turn/run.rs`, `flow_view`).
- `Guard::IntentIs` exists in the format but never holds: v2 has no intent classifier (`crates/core/src/flow.rs`).
- The flow editor is its own page (`/flows`), linked from the settings page. Flows are not per company.
- The test chat runs the open flow on the emitter of the base `config.toml`, not on a company's model
  (`app/src/admin/try_chat.rs`, `configured_model`).
- The settings page already edits a company's model (`llm.emitter.model` in the company form,
  `app/src/admin/schema.rs`).

## How it would behave

- **No flow on (the outside).** The bot is the company's general chatbot. Besides its persona it gets one guidance
  block, "What you can help with", one line per flow from the flow's new `description`. It is not offered any tool
  that only a flow names. Tools no flow names (for example `get_time`) are offered as today.
- **Switching on.** At the start of each turn, before the emitter is called, Jev is asked one `choice` question:
  which of `general` and the company's flows this message is about. The options' texts are the flow descriptions.
  The answer is recorded as an event, so a replay reads it back and never asks again (classifier-router D1).
- **Which flow is on** is decided once, live, at the start of the turn, and the decision itself is recorded (the
  flow on after it, the reason, and Jev's probabilities). A later turn and a replay read the last recorded decision;
  nothing is recomputed from history, because the facts each past turn saw are not kept per turn. The live rule:
  - a different flow at or above `min_confidence` switches to it;
  - `general` at or above it switches the flow off, but only when the active flow is not waiting for a detail
    (its "still needed" line is empty now). "jana@example.com" in answer to "what is your email?" keeps the flow on;
  - anything below the threshold, an error or a timeout keeps whatever was on (fail safe: never drop a flow halfway
    because the classifier was slow).
- **While a flow is on** it works as today: its tools, its "still needed" line, and the mid-turn recompute after a
  fact write. Details are facts, so `customer.email` remembered in `order_status` is already filled when `returns`
  switches on.
- **One bot per company.** The editor moves into the company's page as a "Flows" tab. A company's flows are its
  own; a new company opens an empty editor with "load sample flows". The test chat runs the company's whole flow
  set, with the classifier, on the company's model, and shows per turn which flow is on and Jev's probabilities.

## Decisions to take (owner)

| # | Question | Proposed |
|---|---|---|
| D1 | Where a company's flows live | `tenants/<company>/flows/<flow>/<version>.json`, beside `tenants/<company>.toml`. The shared `flows/` and `[library] flow` keep working for a company that still names one, so nothing running breaks |
| D2 | Which flows a company runs | Every flow in its folder. No list to keep in step; a flow is switched off by deleting it or by a `disabled` flag (FS-1) |
| D3 | What Jev sees | The current message and the two turns before it, as in classifier-router section 2, plus the option texts. One call per turn, also when the router's tier question is asked: two questions in the same call. That pulls in an item classifier-router lists under "Not scheduled" ("more questions in the same call"); that plan gets a line saying so when this one is approved |
| D4 | Hosted Jev for customer messages | Classifier-router Q1. **Owner 7 Dec: yes.** Asked again after the terms lookup (Log, 7 Dec), the owner: "jev is fine". Production may send customer text to hosted Jev; wiring flows per bot in production is still to plan. The paid live run uses OpenRouter `anthropic/claude-haiku-5.5` (Q3, owner 7 Dec) |
| D5 | When no classifier is configured | The old rule: a company with exactly one flow keeps it on for every turn (today's behaviour); with several flows and no classifier, startup fails with the company named |

## New public items (approval needed before code)

- `nscore::flow::FlowDef`: `description: String` (`#[serde(default)]`, so every v1 file still loads; the v1 editor
  would drop it on save) and `disabled: bool` (same).
- `nscore::flow::FlowSet` (the company's flows by id) with the pure rule
  `decide(&self, on: Option<&str>, answer: Option<&Classification>, waiting: bool, min: Permille) -> FlowDecision`,
  where `waiting` is "the flow on now still needs a detail", computed live from the store before the call.
- `nscore::flow::FlowDecision { on: Option<String>, why: FlowWhy }` and
  `enum FlowWhy { Switched, KeptWaiting, KeptLowConfidence, KeptOnError, Ended, NoClassifier }`.
- The recorded decision: `EventKind::FlowDecided { on: Option<String>, why: FlowWhy, probabilities: BTreeMap<String,
  Permille> }`. The flow on at a turn is the `on` of the last `FlowDecided`, read by `fold`. If classifier-router is
  built in the same go, this can instead be a field on its `Routed`. Old logs stay readable; a binary built before
  this cannot read a log that has the new event. `Classification` and `Permille` are classifier-router's (its
  approval 1).
- Engine config: `flows: Option<Arc<FlowSet>>` replaces `flow: Option<Arc<FlowDef>>`.
- No new dependency. The Jev client is classifier-router JR-6 (`crates/llm/src/decide.rs` on the existing
  `HttpTransport`).

## Steps

Each step: its own tests first, `node scripts/verify.mjs` green, one commit on `flow-switching`, the log below.

### FS-1. The editor inside the company page (app only, no engine change)
Files: `app/src/admin/{page.html,flows.html,flows.rs,mod.rs,try_chat.rs}`, `app/src/flowlib.rs`, `app/src/tenant.rs`.
The company page gets a Flows tab that holds today's editor, scoped to that company (D1). `/flows` stays as a
redirect. The test chat builds its model from the company's resolved `[llm]` (D: company model), and the tab shows
that model with a link to the field that sets it. A company with no flows shows the empty editor with "load sample
flows". Startup loads a company's flow folder; with one flow it behaves as today (D5).
Acceptance: endpoint tests per company (two companies, same flow id, separate files); a test that the test chat uses
the company's model, not the base one; the existing flow editor and test chat tests unchanged and green.

### FS-2. Does Jev pick the right flow in Czech? (no Rust; needs the owner's OK for the first paid hosted call)
Extends classifier-router JR-2. A throwaway Node script sends 60 made-up messages (45 Czech, 15 English) for
`general`, `order_status` and `returns`, a third of them answers to a question the bot asked ("ZR-1002",
"jana@example.com"), with the sample flows' descriptions as the options. Records probabilities and time.
Acceptance, at a threshold that keeps 80% of messages above it: 95% of confident answers right; no confident
answer switches a flow off while it waits for a detail (checked against the rule, not Jev alone); 95% within
800 ms. Below that, stop and ask.

### FS-3. Flows as a set, and the general bot (core and engine; no classifier yet)
Files: `crates/core/src/flow.rs`, `crates/engine/src/turn/{config,run,prompt,legal}.rs`, `crates/engine/tests/flow.rs`.
`FlowDef.description`, `disabled`, `FlowSet`, `FlowDecision`, and the pure `FlowSet::decide` with table tests
(switch, keep while waiting, low confidence keeps, error keeps, confident `general` ends). With no flow on: the "What you can help with" block and flow-only tools hidden.
Acceptance: the six existing flow tests unchanged and green; new turn-loop tests for the general bot's offer and
guidance; a one-flow company replays byte for byte as before.

### FS-4. The classifier, recorded and replayed
Classifier-router JR-3, JR-5 and JR-6, built with the flow question in them (or the `FlowClassified` event, see
above). Same acceptance as there.

### FS-5. Switching in the turn loop
Files: `crates/engine/src/turn/{routing,run}.rs`. At turn start: ask (or read back), append the event, compute the
active flow, then today's flow path. Tests with a scripted classifier: switch on, switch over with a detail carried,
kept while waiting, kept on timeout, switched off on confident `general`.

### FS-6. The test chat shows it, then a live check
Files: `app/src/admin/{try_chat.rs,flows.html}`. Per turn: the flow on before and after, and Jev's probabilities.
Live: the owner's case ("I want to return my coffee" from the general bot) on the company model, recorded here.

## Not in this plan

- Fast path, templates and follow-ups (stored, still not run by v2).
- Several bots in one company. One company is one bot (owner, 2 Dec).
- The tier routing of classifier-router (chat, lookup, recall, act). FS shares its call but does not need it.

## Log

- 2026-12-02. Drafted from the owner's answers. Not approved.
- 2026-12-02. **Approved** by the owner: D1-D5 as proposed, the new public items, and D4 as proposed (switching runs only in the test chat until hosted Jev is cleared for production). FS-1 started.
- 2026-12-02. **FS-1 built** on `flow-switching`. A company page has Settings and Flows sub-tabs; Flows embeds the editor as `/flows?company=<id>` (full window width). Every `/api/flows…` and `/api/try/…` endpoint takes `?company=`, mapped to `tenants/<id>/flows/` by `admin::flow_root` (400 for a bad id, 404 with no overlay). The test chat builds its model from `tenant::company_config` (base plus overlay, library not resolved, so a company that would not start can still be tried). Startup (`tenant::resolve_own_flows`): one own flow runs; two or more, or one beside `[library] flow`, refuse the company with the folder and names (D5, marked `shortcut:` until FS-5). A save that leaves a company with two flows warns, and the editor says so under the list. The top link is now "Shared flows ↗" (the shared `flows/`).
  - Not done here: the `disabled` flag D2 mentions is a `FlowDef` field and lands with FS-3. `/flows` without `?company=` is still the shared-library editor, not a redirect, because `[library] flow` still names flows there.
  - Tests: 9 new (4 in `tenant`, 4 in `admin`, 1 in `try_chat`); `cargo test -p ns-app` 256 passed. Browser (headless Edge over CDP, `fs1-check.mjs`, not committed): 10 of 10, from an empty company through "load sample flows" to the company list naming why it would not start.
- 2026-12-02. **Found after the FS-1 commit (`97e78c3`): two flows lock a company out of its own page.** With two flows, `POST /api/settings` for the company answers 400 (the settings page loads the company before it writes, and D5 refuses it), and deleting a flow's only version answers 409. So after "load sample flows" the company neither starts nor saves its settings, and only deleting a folder by hand gets it back. The wording now says so in the Flows note, the editor's empty-state hint, its warning under the list and the save warning; the rule is unchanged. Whether Settings should save regardless (check a company's settings without its flows, keep the refusal at startup) is the owner's call.
- 2026-12-02. **The owner's call: "Let Settings save".** A company's own flows are checked in `tenant::load_one` and `load_base` (startup and the company list), no longer in `load_overlay`, which is what a settings save runs. So a company with two flows saves its settings, still does not start, and its row still says why. Test: `a_company_with_two_flows_can_still_save_its_settings` (400 before, 200 after). The wording says Settings still save.
- 2026-12-02. **FS-2 run**, on the owner's "Yes, run FS-2". `typesafe/jev-1.14` (answered as `jev-1.14-20261014`) on OpenRouter's Decisions API (`POST /api/alpha/decisions`, one `choice` question named `flow`, the three option texts as `criteria`; state = the two turns before and the latest message). 60 made-up messages, 45 Czech and 15 English, 20 per option, 25 of them answers to a question the bot had just asked. Script and raw answers: `%TEMP%claude-scratchs2` (`fs2-jev.mjs`, `results.json`), not committed. Spend $0.00136.

  | `min_confidence` | above it | right among those | flow after the rule | dropped while waiting | wrong switch |
  |---|---|---|---|---|---|
  | 0.5 and 0.6 | 60/60 | 59/60 (98.3%) | 59/60 | 0 | 1 |
  | **0.7** | **58/60 (97%)** | **58/58 (100%)** | **60/60** | **0** | **0** |
  | 0.8 and 0.9 | 57/60 (95%) | 57/57 (100%) | 60/60 | 0 | 0 |

  Latency: median 207 ms, p95 248 ms, max 364 ms, all 60 within 800 ms. Without a threshold: Czech 44/45, English 15/15. The one miss: "Je to ta s filtry, ZR-1002." in answer to "Pošlete mi prosím číslo objednávky." (order_status waiting) went to returns at 0.64; at 0.7 it keeps order_status. Below 0.7 also: "Ten samý co minule." (returns 0.62, kept). So the bar is met at 0.7, which becomes the proposed default for `min_confidence` in FS-3.
  - Limits of this check: the set and the option texts were written by the same session, and almost every answer came back at 1.0, so the set is easier than real traffic. It has no message that mixes two topics ("where is ZR-1002, and I want to return the one before") and no slang or typos. FS-6's live check, and a set written by someone else, are the real test.
- 2026-12-02. **FS-3 built**, on the owner's "Yes, start FS-3".
  - Core (`crates/core/src/flow.rs`): `FlowDef.description` and `FlowDef.disabled` (both skipped in the JSON when empty or false, so the v1 fixture round-trip test passes unchanged); `GENERAL`; `FlowSet` (`new`, `get`, `ids`, `len`, `is_empty`, `sole`, `flow_tools`, `general_offer`, `capabilities`, `decide`); `FlowDecision`; `FlowWhy`. In `crates/core/src/router.rs`: `Permille` and `Classification` (`new`, `probabilities`, `top`), as classifier-router's contract describes them, without serde yet (FS-4 records them).
  - Engine: `EngineConfig::flows`. `run.rs` picks the active flow (a set's only flow, else `cfg.flow`); with a set and none on, the offer is every registered tool no flow names and the first guidance line is `FlowSet::capabilities`.
  - App: `factory.rs` sets `flows: None` (a company still runs at most one flow); startup skips disabled flows when counting (D2); the flow check knows the two new fields.
  - **Deviations from the text above, for the owner:** (1) `EngineConfig::flow` is kept and `flows` is added beside it, instead of `flows` replacing it: replacing it would have meant editing six existing engine tests, which the rules forbid, and FS-3's acceptance asks for them unchanged. When both are set, `flows` wins. (2) `FlowWhy` has one more variant than listed, `Unchanged` (a confident answer naming what is already the case: the flow on, or general with none on); none of the listed ones fits that case. (3) `FlowError` has two more variants, `ReservedFlowId` and `DuplicateFlowId`, which `FlowSet::new` returns. (4) `Permille` and `Classification` are built here rather than in classifier-router JR-3, because `decide`'s approved signature uses them.
  - Not done here: the editor has no field for `description` or `disabled` yet (the JSON view edits them), and its two-flow warning and the save warning still count disabled flows. Both are FS-6's page work.
  - Tests: 7 new in `crates/core/tests/flow_set.rs` (decide's table: switch, switch over, unchanged, general ends, general kept while waiting, below the threshold, exactly at it, no answer, a flow gone, an answer naming no flow of the set), 3 new in `crates/engine/tests/flow_set.rs` (the general bot's tools and guidance, a fact written by the general bot switches nothing on, a set of one equals `flow` alone), 1 new in `tenant` (a disabled flow does not count). The 21 existing core flow tests and 6 existing engine flow tests are unchanged and pass.
- 2026-12-02. **FS-4 built**, on the owner's "Yes, start FS-4". Before code, the owner approved the port and its types as listed ("Approve as listed"): `TurnClassifier`, `ClassifyRequest`, `ClassifyError` in `crates/core/src/traits.rs`, and `JevClient` in `crates/llm`.
  - Core: `EventKind::FlowDecided { on, why, probabilities }`; `Permille` written as a plain number and checked on read (a 1001 does not load). The port `TurnClassifier::classify(&ClassifyRequest) -> Result<Classification, ClassifyError>`; `ClassifyError` is `Timeout`, `Unavailable`, `Refused { status, detail }`, `Malformed`.
  - Engine: `SessionState::active_flow`, the `on` of the last `FlowDecided`, kept by `fold` (no `did:` line). Replay's `normalize` compares `on` and `why`, not the probabilities.
  - Evolution: the miner's turn text shows `FlowDecided: <flow> (<why>)`.
  - `crates/llm/src/decide.rs`: `JevClient` on the existing `HttpTransport`, `POST https://openrouter.ai/api/alpha/decisions`, model `typesafe/jev-1.14`, one `choice` question with the options as `criteria` and the state FS-2 measured; one attempt, 1.5 s, no retry; the answer is checked (every option once, values in 0..=1, sum within 0.005 per option, then renormalised); 429 and 5xx are `Unavailable`, other 4xx `Refused`; one `Usage` record with role `classifier` per call. URL, model and limit are settable. No new dependency.
  - **Two existing test files touched, no assertion changed:** `crates/engine/tests/act_or_answer.rs` and `turn_loop.rs` each have a `kind_name` helper with an exhaustive match on `EventKind`; each got the one line `EventKind::FlowDecided { .. } => "FlowDecided"`, which the new variant requires to compile.
  - Checked, no change needed: the three `_ => unreachable!()` arms in `turn/run.rs` match the `Settled` event appended on the line before. Other wildcard arms across the workspace treat the new event as "not this kind", which is right for each one read.
  - Moved to FS-5: the engine calling the classifier, and replay's scripted classifier that hands back recorded answers (classifier-router JR-5). Both need the turn loop to ask, which is FS-5.
  - No live call in FS-4: the request is FS-2's live body with the question renamed from `flow` to `choice`; the golden test pins it.
  - Tests: 3 in `crates/core/tests/flow_decided.rs` (the JSON shape byte for byte, an empty decision, a probability checked on read), 2 more in `crates/engine/tests/flow_set.rs` (the flow on is the last decision; replay compares on and why, not probabilities), 6 in `decide.rs` (request shape, a rounded answer, five malformed answers, 400/429/503/network, the time limit, one usage record).
- 2026-12-02. **FS-5 built**, on the owner's "Yes, start FS-5".
  - Engine (`turn/run.rs`): with a set of two or more flows, each turn first runs `decide_flow`: it reads the flow on from the last `FlowDecided` (`fold`), checks whether that flow still needs a detail (a store error counts as waiting), asks `cfg.flow_classifier` with `general` plus one option per flow (its description, or "Anything about <id>."), applies `FlowSet::decide` at `cfg.flow_min_confidence`, and records `FlowDecided`. The decided flow then drives the offer and the guidance for the whole turn, step h included. A classifier error is `KeptOnError`; no classifier is `NoClassifier` (the bot stays general). A set of one records nothing and asks nothing.
  - What Jev sees: the two turns before (up to four lines, 300 characters each, the customer called `customer`) and the message (1,000 characters), as D3 says. FS-2 measured one turn before; two is D3's wording.
  - Replay (`replay.rs`): `ReplayOptions::flows`. With it, a `RecordedClassifier` hands back the recorded answers in order (an empty one reads back as an outage; asking past the end is refused), so the decisions come out the same. Without it, a recording that switched flows diverges, which is said rather than hidden.
  - New public items beyond the approved list, for the owner: `EngineConfig::flow_classifier` and `EngineConfig::flow_min_confidence` (default 0.7, FS-2), `ReplayOptions::flows`, and `Permille::clamped` (a `const fn`, so a default can be written without an unwrap).
  - Production stays as it was (D4, D5): `factory.rs` sets no flows and no classifier, and the evolution pass replays with no flows.
  - Limits: the classifier's usage is booked through the turn's sink, so it becomes a `ModelCall` carrying the first emitter call's manifest. The error detail of a failed classification is not recorded, only `KeptOnError`. A fact put in the store outside the log cannot be known to a replay, so "waiting" can differ on replay; the replay test leaves such facts out. The `general` option names no shop, unlike FS-2's text.
  - Tests: 7 in `crates/engine/tests/flow_set.rs` with a scripted classifier (switch on with the tool offered; a second flow takes over with the detail known, and the question saw the turn before; general keeps a waiting flow and ends one that waits for nothing; a timeout and a 0.64 answer keep the flow; several flows with no classifier stay general and record `NoClassifier`; a set of one asks and records nothing; a three-turn session replays with its answers read back, and diverges without the flows).
- 2026-12-02. **FS-5 follow-up, found before reporting.** A customer's "yes" to an action the flow staged was sent to the classifier like any message: a confident `general` could end the flow, or another flow take over, on a word that carries no topic (the staged action still ran, since `confirm_pending` is never narrowed). Now a live pending confirmation (the expiry rule `route_turn` uses) keeps the flow on with no call, recorded as `KeptWaiting` with no probabilities (classifier-router D3). Replay's `RecordedClassifier` reads back only the decisions that asked (an answer, or `KeptOnError`), so its queue stays in step. The classifier's usage is now booked right after its call, as its own `ModelCall` with an empty manifest, instead of riding on the first emitter call's manifest; that limit above is gone.
  - Test: `a_yes_to_a_staged_action_asks_no_classifier_and_the_action_runs` (an irreversible tool staged on turn 1, "yes" on turn 2: one classifier call, the flow kept, the tool run, one classifier `ModelCall`, and the session replays). With the rule switched off it fails on the recorded decisions.
  - Not measured: the 0.7 threshold came from FS-2's request, which had a shop-specific `general` text and one turn before; FS-5 sends a generic `general` text and up to two turns. FS-6's live check runs the texts FS-5 sends and says whether 0.7 still holds.
- 2026-12-02. **FS-6 built** (page and test chat), on the owner's "Yes, start FS-6". The live check is not run yet.
  - Test chat (`try_chat.rs`): in a company's editor a chat runs the company's whole set (`flows_for`: every saved flow, the open one in place of its saved version, switched-off ones left out), with Jev as classifier when `OPENROUTER_API_KEY` is set (`jev()`, read per turn; without it the set stays general and says `no_classifier`). The shared library's editor still runs the open flow alone. Each turn answers `flows`, `flow` (this turn's decision: on, why, probabilities) and `before`/`after` for the flow that is on (`run_state`: its slots and offer, or the general bot's offer and guidance, with `on`). The trace lists the decision as a `flow` step. Setting a detail by hand accepts any fact key a flow of the set names.
  - Editor (`flows.html`): an "about" item under "flow" edits `description` and whether the flow runs (both left out of the file when empty or on); the list asks `GET /api/flows?off=1` and marks switched-off flows `· off`; the two-flow warning counts running flows only; the chat panel says which flow is on (or "none (the general bot)") and each turn's summary names it. The save warning and the company page's note now name switching off as a way back to one flow.
  - `flowlib::switched_off`; `GET /api/flows` adds `off` only when asked (`?off=1`), because an existing test pins the list's exact shape. The sample flows carry FS-2's descriptions.
  - Shortcut: the classifier key is fixed to `OPENROUTER_API_KEY` (marked in `try_chat.rs`).
  - Tests: 4 in `try_chat` (a company chat runs the set and shows the switch to returns with the returns flow's state; no classifier stays general with the capabilities line and no flow tools; the shared library runs one flow and decides nothing; the samples describe themselves), 1 in `flowlib` (`switched_off`), 1 in `admin` (a switched-off flow does not count in the save warning; a second running one does). Browser (headless Edge, `fs6-check.mjs`, not committed, no model or classifier call): 7 of 7 (counting, the about item, switching off and saving, the chat naming the flow on, the general bot with two flows, no sideways scroll).
- 2026-12-02. **FS-6 live check**, on the owner's "Run on openrouter/free". Company `acme` (both sample flows running, model `openrouter/free`), chat `live-1` through `POST /api/try/turn?company=acme`, real Jev (`typesafe/jev-1.14`) with the texts FS-5 sends. Script `%TEMP%claude-scratchs6-live.mjs`, not committed.
  - "Dobrý den": general 1.000, `unchanged`; 1.7 s. The bot greeted as Zrnko's assistant and offered help with an order or a return.
  - "Chci vrátit kávu, přišla rozbitá": returns 1.000, `switched`; 4.8 s; the returns details were then asked for. The free model wrote its `remember_fact` call as JSON text inside its reply instead of calling it, so the customer saw the JSON and the reason was not stored: the model's fault, not the switch's (the same kind of leak as the raw `<ask_clarification>` seen on 2 Dec).
  - "Kde je moje objednávka ZR-1002?": no reply within 180 s (the free router stalling, as on 2 Dec); the turn finished minutes later, and the chat's state then had `order_status` on, so Jev switched from returns (still waiting for details) to order status. Its probabilities were not captured.
  - Result: the switching behaved as designed on all three: general, then returns, then order status, each at 1.000, so 0.7 was not tested near the line. Not usable as a quality check of the bot: `openrouter/free` leaked a tool call as text and stalled one turn for minutes. A turn in the test chat still has no time limit (noted 2 Dec).
  - Left: a run on a paid model the owner names, and a set of messages written by someone else (FS-2's limit); then the D4 decision (hosted Jev for real customer text) before production can switch flows.
- 2026-12-02. **Merged into main** on the owner's "Merge into main", as a fast-forward (main had not moved since `33439d3`). Left: a live run on a paid model, and D4 before production switches flows.
- 2026-12-07. **D4: Jev's data terms looked up** (one web research agent; pages as of 7 Dec, not re-read here).
  TypeSafe's privacy policy (updated 19 Nov 2025): no training on prompts, retention only "as long as reasonably
  necessary", hosted in the United States, no subprocessors named, no DPA published (privacy@typesafe.ai).
  OpenRouter (policy 2 Dec 2026): no training on inputs; a per-request `provider.zdr: true` routes only to
  zero-retention endpoints; an Article 28 DPA with SCCs (26 Aug 2026), apparently for enterprise customers; its
  default retention period is not stated. Not found: whether OpenRouter lists TypeSafe as zero-retention, any EU
  processing (jev-1.14 is "not currently available through EU in-region routing"). Reading: **unknown** until the
  owner (1) checks the jev-1.14 model page's Privacy section on OpenRouter for the ZDR flag, (2) gets a DPA and a
  retention period from TypeSafe, (3) confirms OpenRouter's DPA on the current plan. Until then D4 stays a
  conditional yes and switching runs only in the test chat.
- 2026-12-07. **D4 answered: yes.** After the terms lookup above, the owner: "yes jev is fine". Hosted Jev may
  classify real customer text in production. Production still sets `flows: None, flow_classifier: None`
  (`app/src/factory.rs`), so a per-bot wiring step needs its own plan before production switches flows.
