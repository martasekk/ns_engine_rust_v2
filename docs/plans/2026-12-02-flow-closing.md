# Flow closing: letting "that's all" end a flow that still waits (2 Dec 2026)

State: **draft, waiting for the owner** (decide D1 after FC-1's numbers; approve the public items and the test
changes below). Branch `flow-closing`, stacked on `flow-handoffs` (it uses the rest node). Step ids `FC-<n>`. Rules:
`CLAUDE.md`, `docs/rust-guardrails.md`.
Related: `2026-12-02-flow-switching.md` (the switch rule this changes, and FS-2, the Jev measurement reused here),
`2026-12-02-flow-handoffs.md` (the rest node an ended flow goes back to; FH-4's live run found this).

## What the owner asked (2 Dec 2026)

FH-4's live run: after a back-edge forgot the order number, the customer wrote "No, that's all for now, thank you."
Jev answered `general` at 0.93, but `returns` stayed on (`kept_waiting`), because it still waited for the order
number. Asked "Should a confident general from Jev end a flow that still waits for a detail?", the owner answered
"Plan that change".

## Today (read 2 Dec)

- `FlowSet::decide` (`crates/core/src/flow.rs`): a confident `general` ends the flow on, back to the rest node
  (`Ended`), **unless that flow still waits for a detail** (`KeptWaiting`). A confident other flow switches even
  while waiting. The rule's reason (flow-switching plan): "jana@example.com" in answer to "what is your email?" must
  not end the flow.
- FS-2's measurement (60 messages, raw answers kept in the session's temp folder) never needed that guard: all 13
  replies given while a flow waited scored `general` = 0. Jev reads the two turns before, so it names the flow, not
  `general`.
- The same data shows the catch. To Jev, a closing ("Ne, to je vše, hezký den.") and a side question asked
  mid-flow ("Great. Do you sell grinders?") are both `general` at 1.0. Any rule that reads only `general`'s score
  ends the flow on a side question too. Today the flow stays on, the model answers the side question in text, and
  the flow carries on.
- Where it applies: sets of two or more flows, which today means the test chat only. `ns-app` runs at most one flow
  (flow-switching D4, D5), so production does not change. The test chat keeps its log in memory, so no stored log
  replays differently.

## Decisions (owner)

| # | Question | Proposed |
|---|---|---|
| D1 | Which rule | **B, unless FC-1 says otherwise.** A: a second, higher bar. `general` at or above `flow_end_confidence` (proposed 0.9) ends even a waiting flow; between 0.7 and the bar, waiting keeps as today. One number, no new option, but it also ends a waiting flow on a confident side question. B: a new option for Jev, `closing` ("the customer is finished: thanks, goodbye, that's all, never mind, no more questions"). `closing` at or above `min_confidence` ends the flow on, waiting or not; `general` keeps a waiting flow as today. It separates the two cases, at the cost of one more option in a question FS-2 measured with three. |
| D2 | What an ended flow keeps | Its details stay in memory (they are facts). Ending forgets nothing, as `Ended` does today. If the customer comes back, the flow finds them filled. |
| D3 | The reason recorded | Reuse `FlowWhy::Ended` (its label: "ended: back to the rest node"). The recorded probabilities show whether `closing` or `general` ended it. No new event variant. |
| D4 | At rest | `closing` while resting (the rest flow or the general bot) changes nothing (`Unchanged`). The rest flow is never ended by a closing. |
| D5 | A pending confirmation | Unchanged: a live staged action asks Jev nothing (classifier-router D3), so "no, that's all" in reply to a confirmation request cannot end the flow. The staged action expires as today. |

## New public items (approval needed before code)

- Rule B: `nscore::flow::CLOSING` (`"closing"`), a reserved id like `GENERAL` and `REST`. `FlowSet::new` and the
  editor's check refuse a flow so named (`FlowError::ReservedFlowId`, existing). Its option text is a private
  constant in the engine, beside `GENERAL_OPTION`. `decide`'s signature does not change.
- Rule A instead: `EngineConfig::flow_end_confidence: Permille` (default 900), and a fifth parameter on
  `FlowSet::decide`.

## Existing tests this changes (approval needed)

- Rule B: two assertions on Jev's option list gain `"closing"`:
  - `crates/engine/tests/flow_handoff.rs`, `the_rest_flow_is_on_at_the_start_and_keeps_the_general_bot_s_tools`:
    `["exchange", "general", "pickup", "returns"]`;
  - `crates/engine/tests/flow_set.rs` (line 468): `["general", "travel", "weather"]`.
  The decide table in `crates/core/tests/flow_set.rs` is unchanged; `general` kept while waiting stays a case.
- Rule A: every `decide(...)` call in the core decide-table tests gains the new argument. No assertion changes, but
  the test code does.

## Steps

### FC-1. Measure before choosing (Jev only, about $0.002)
Files: none committed. A copy of FS-2's script (`fs2-jev.mjs`) in a scratch folder.
- FS-2's 60 messages, plus 36 new ones, half Czech and half English, all sent while a flow waits for a detail:
  - 12 closings ("to je vše, díky", "never mind, I'll sort it out later", "ok bye");
  - 12 side questions ("do you sell tea?", "jakou máte otevírací dobu?");
  - 12 hard detail answers (a bare number, "the same as last time", "the one with the filters", an email with a
    typo).
- Each message is asked twice: with today's options (rule A, read at bars 0.8, 0.9 and 0.95), and with `closing`
  added (rule B).
- Reported as a table per rule: closings that end, side questions that keep the flow, detail answers that keep it,
  and FS-2's 60 still right. The bar for adopting a rule: no detail answer drops the flow, FS-2's 60 stay at least
  as right as before, and most closings end.
- Limit, as in FS-2: the set is written by the session that will build the change.

### FC-2. The rule (core, engine)
Files: `crates/core/src/flow.rs`, `crates/engine/src/turn/run.rs`, `docs/flows-spec.md`.
- Rule B:
  - `CLOSING` reserved;
  - `decide`: `closing` at or above the threshold ends the flow on, back to the rest node (`Ended`), waiting or not;
  - at rest, it is `Unchanged`;
  - `flow_options` adds the `closing` option whenever the set switches.
- Tests:
  - core: closing ends a waiting flow; closing at rest is unchanged; closing below the threshold keeps the flow; a
    flow named `closing` is refused;
  - engine: a waiting flow ended by a closing goes to the rest flow, and the session replays; a side question
    (`general`) still keeps a waiting flow.

### FC-3. The editor and a live check (app)
Files: `app/src/admin/flows.html`, `app/src/admin/flows.rs` (the reserved id in the check, already wired for
`general` and `rest`).
- The company map's switch box: "a closing ("that's all") ends a flow even while it waits". The decision trace shows
  `closing`'s probability like any option.
- Live check, repeating FH-4's: Jana's conversation through the cancel back-edge, then "No, that's all for now, thank
  you." It should end `returns` and rest on `triage`. Then a side question asked while `returns` waits should keep
  `returns`. Recorded in this plan's log.

## Not in this plan

- **Ending a flow because it is done** (no detail missing, its last action ran): that is the automatic return the
  owner ruled out (handoffs H-D9).
- **Production sets of flows**: still the flow-switching plan's D4 and D5.
- **The step limit** (5 actions) that a message carrying four details ran into in FH-4's live run: a separate,
  engine-wide question.

## Risks

- **One more option** may pull probability from the flows, so FS-2's 97% could drop. FC-1 measures it, and FS-2's
  60 are in the bar.
- **A closing that also asks something** ("thanks, and where is ZR-1002?") should go to `order_status`, not
  `closing`. FC-1 includes two such messages.
- **Wording drift.** "Never mind" in reply to "which order?" might mean "skip it", not "goodbye". With either rule
  the details stay in memory (D2), so ending is cheap to undo: the next message about the order switches the flow
  back with its details still filled.

## Progress

- [ ] FC-1 measure
- [ ] FC-2 the rule
- [ ] FC-3 the editor and a live check

## Log

- 2026-12-02. Drafted on the owner's "Plan that change", after FH-4's live run. Read before drafting: `decide`, the
  flow-switching plan's rule and FS-2's raw answers (13 of 13 waiting replies scored `general` 0; side questions
  and closings both scored `general` 1.0).
