# Flow exits: letting "that's all" end a flow that still waits (2 Dec 2026)

State: **draft, waiting for the owner** (approve the format change and the public items below, then FC-1 measures
before any code). Branch `flow-closing`, stacked on `flow-handoffs` (it uses the rest node). Step ids `FC-<n>`.
Rules: `CLAUDE.md`, `docs/rust-guardrails.md`.
Related: `2026-12-02-flow-switching.md` (the switch rule this extends, and FS-2, the Jev measurement reused here),
`2026-12-02-flow-handoffs.md` (edges and the rest node; FH-4's live run found the problem).

## What the owner asked (2 Dec 2026)

1. FH-4's live run: after a back-edge forgot the order number, the customer wrote "No, that's all for now, thank
   you." Jev answered `general` at 0.93, but `returns` stayed on (`kept_waiting`), because it still waited for the
   order number. Asked "Should a confident general from Jev end a flow that still waits for a detail?", the owner
   answered "Plan that change".
2. On the first draft (a new `closing` option, or a higher bar for `general`), the owner proposed instead: "jev
   should get access to the potential edges of the current flow, the ones that fulfill the conditions or have none,
   and then decide". Their lean was that Jev chooses only between the flow's edges, "even though on most settings it
   would probably lead to everything", and they asked for Fable's view.
3. Fable's read (code and plans only, nothing run): keep every flow as an option, and add explicit flow-level
   **exits** that Jev may take, rest only at first. Its reasons:
   - with edges only, a topic change mid-flow ("where is ZR-1002?" on `returns`) has nowhere to go;
   - Jev tells a side question from a new topic only because the other flows are options;
   - "edges to everything" carries no information, and a flow added later becomes unreachable from the old ones;
   - a flow with no edges would be stuck.

   The owner chose it: "Fable's: all flows + exits".

## Today (read 2 Dec)

- `FlowSet::decide` (`crates/core/src/flow.rs`): a confident other flow switches, even while the flow on waits. A
  confident `general` ends the flow on, back to the rest node (`Ended`), unless that flow still waits for a detail
  (`KeptWaiting`). An answer naming something not in the set (`rest` included) counts as `KeptOnError`.
- Jev's options (`flow_options`, `crates/engine/src/turn/run.rs`): `general` (`GENERAL_OPTION`: "Small talk,
  greetings, thanks, or a general question about the company…") plus every flow but the rest flow, each with its
  description.
- Edges (`then` on an action) fire only after the action's tool returns. Jev never sees them.
- FS-2's 60 messages (raw answers kept in the session's temp folder):
  - all 13 replies given while a flow waited scored `general` = 0;
  - closings ("Ne, to je vše, hezký den.") and mid-flow side questions ("Great. Do you sell grinders?") both scored
    `general` = 1.0.

  So `general` cannot tell the two apart. The guard is right to keep a waiting flow on `general`.
- Where it applies: sets of two or more flows, which today means the test chat only. `ns-app` runs at most one flow,
  and `decide_flow` skips sets of one, so production does not change. The test chat keeps its log in memory, so no
  stored log replays differently.

## Design

- **Exits.** A flow may list exits, `exits: [{to, when?, description?}]`. An exit is a way out that Jev may take at
  the start of any turn. It is separate from tool edges (`then`), which mean "after this tool returned". Jev must not
  take those before the tool ran, or it could book a pickup with no return filed.
  - In this plan `to` may only be `rest`. Exits to another flow are left out: every flow is already an option, so
    such an exit would be ambiguous.
  - At most one exit per target.
  - `when` is a guard over details, as on an edge (`role_is` allowed). An exit whose `when` does not hold is not
    offered.
  - `description` is the option text Jev reads. Without one, the engine's built-in rest text is used.
- **Jev's options while a flow is on:** as today (`general`, and every flow, the one on included, under its id and
  description), plus `rest` when the flow on has an exit to rest whose `when` holds. At rest, the options are as
  today.
- **The rule (`decide`):**
  - a confident `rest` ends the flow on, back to the rest node (`Ended`), waiting or not, provided that flow offered
    the exit;
  - a `rest` answer without an exit on offer is `KeptOnError`, as today;
  - `general` keeps a waiting flow, as today. That is the side question.
  - Everything else is unchanged.
- **Built-in rest text** (a private engine constant, FC-1 measures it): "The customer is finished with this topic:
  says that is all, thanks and goodbye, never mind, or wants nothing more." Whether `GENERAL_OPTION` loses "thanks"
  when `rest` is on offer is D3.
- **Nothing is forgotten** on an exit. `validate` already refuses `forget` on an edge to `rest`, and exits carry no
  `forget`. Details stay in memory, so a customer who comes back finds them filled.
- **Replay** needs no change. `RecordedClassifier` reads back the recorded probabilities in order and ignores the
  request, and `decide` reads the flow on's exits from the set, as replay rebuilds it.
- **Samples:** `returns` and `arrange_pickup` gain an exit to rest. `triage` (the rest flow) and `order_status` get
  none. `order_status` waits for an email and an order number, so it keeps today's behaviour, for comparison.

## Decisions (owner)

| # | Question | Proposed |
|---|---|---|
| D1 | All flows as options, or only the flow's edges | **All flows plus exits** (owner, 2 Dec, after Fable). A strict per-flow "only my exits" mode may come later, as an opt-in, if a measurement shows a need. |
| D2 | Exits explicit per flow, or implicit on every flow | **Explicit.** A flow without an exit to rest behaves as today, so nothing changes until an owner adds one. An implicit exit on every flow brings back the side-question risk wherever Jev confuses the two. |
| D3 | `GENERAL_OPTION` while `rest` is offered | **Decided by FC-1.** Today's text says "thanks", which may split "that's all, thank you" between `general` and `rest`, leave both under 0.7, and keep the flow. FC-1 measures both texts; if dropping "thanks" when `rest` is offered is needed, it becomes a second constant. |
| D4 | The field's name | `exits`. |

## New public items (approval needed before code)

- `nscore::flow::Exit { to: String, when: Option<Guard>, description: Option<String> }`, serde with defaults left
  out.
- `FlowDef::exits: Vec<Exit>` (`#[serde(default, skip_serializing_if = "Vec::is_empty")]`). No test builds a
  `FlowDef` as a struct literal (all go through JSON), so no existing test changes.
- `FlowError` variants:
  - `ExitToFlow { to }`: an exit to anything but `rest`, refused in this plan;
  - `DuplicateExit { to }`;
  - `ExitDescriptionEmpty`: a description that is only whitespace.

  `UnknownRole` and `EmptyAnyOf` cover an exit's `when`, as they do for edges, with the exit named instead of an
  action.
- `FlowSet::exit_on_offer(&self, on: &str, details) -> Option<&Exit>`, or an equivalent, used by the engine and the
  test chat.

## Existing tests this changes

None expected. Jev's option list changes only when the flow on has an exit, and no existing fixture has one. The two
assertions on the option list (`crates/engine/tests/flow_handoff.rs`, `crates/engine/tests/flow_set.rs`) stay as
they are. The decide table in `crates/core/tests/flow_set.rs` keeps every case, `general` kept while waiting
included. If a step finds otherwise, it stops and asks.

## Steps

### FC-1. Measure before building (Jev only, about $0.002)
Files: none committed. A copy of FS-2's script in a scratch folder.
- **Messages:** FS-2's 60, plus 36 new ones, half Czech and half English, all sent while `returns` waits for a
  detail:
  - 12 closings ("No, that's all for now, thank you.", "to je vše, díky", "never mind, I'll sort it out later");
  - 12 side questions ("do you sell tea?", "jakou máte otevírací dobu?");
  - 12 hard detail replies (a bare number, "the same as last time", "the one with the filters", an email with a
    typo);
  - including two closings that also ask something ("thanks, and where is ZR-1002?").
- **Option sets:** each of the 36 is asked three ways:
  - today's options;
  - with `rest` offered under the built-in text;
  - with `rest` offered and "thanks" taken out of `GENERAL_OPTION`.
- **Report:** a table per option set: closings that end, side questions that keep the flow, detail replies that
  keep it, mixed messages that switch to the right flow, and FS-2's 60 still right.
- **Bar for going on:** no detail reply and no side question ends the flow, FS-2's 60 stay at least as right, and
  most closings end. If no option set meets it, stop and report, with no code.
- **Limit**, as in FS-2: the set is written by the session that builds the change.

### FC-2. The format (core)
Files: `crates/core/src/flow.rs`, `docs/flows-spec.md`, and a new `crates/core/tests/flow_exit.rs`.
- `Exit`, `FlowDef::exits`, validation, the lookup of the exit on offer, and `decide` taking a `rest` answer when an
  exit is on offer. How `decide` learns that an exit is on offer (a parameter, or a check inside the set given the
  details) is settled in this step, and its signature change, if any, is reported.
- **Tests:**
  - an exit round-trips and is left out when empty;
  - an exit to a flow, a duplicate and an empty description are refused;
  - an exit's `when` decides whether it is offered;
  - a confident `rest` ends a waiting flow that offers the exit;
  - a `rest` answer with no exit on offer keeps the flow (`KeptOnError`);
  - at rest, a `rest` answer is `Unchanged`.

### FC-3. The switch (engine)
Files: `crates/engine/src/turn/run.rs`, `crates/engine/tests/flow_exit.rs` (new).
- `flow_options` adds `rest` with the exit's text when the flow on offers one. `decide_flow` passes what `decide`
  needs. The `GENERAL_OPTION` choice follows D3.
- **Tests:**
  - a waiting flow with an exit ends on a confident `rest` and the turn rests (on the rest flow, with the general
    bot's tools), and the session replays;
  - a side question (`general`) keeps the waiting flow;
  - a flow without an exit is asked exactly today's options;
  - an exit whose `when` does not hold is not offered.

### FC-4. The editor, the samples and a live check (app)
Files: `app/src/admin/flows.html`, `app/src/admin/sample_flows/returns.json` and `arrange_pickup.json`,
`app/src/admin/try_chat.rs`.
- **Editor:** an "exits" row in the flow's "about" section: none, or "to rest", with an optional condition and
  description. The company map draws an exit as a dotted arrow to the rest node, lit when a turn took it.
- **Samples** as in the design. A company that already loaded the samples keeps its old `returns`, as with FH-4.
- **Live check:** FH-4's Jana conversation through the cancel back-edge, then "No, that's all for now, thank you."
  It should end `returns` and rest on `triage`. A side question asked while `returns` waits should keep `returns`.
  Watch whether `triage` answers the goodbye by asking for an email. Recorded in this plan's log.

## Not in this plan

- **Exits to another flow**, and a strict "only my exits" mode (D1).
- **Ending a flow because it is done** (no detail missing, its last action ran): the automatic return the owner
  ruled out (handoffs H-D9).
- **Production sets of flows:** still the flow-switching plan's D4 and D5.
- **The step limit** (5 actions) that a message carrying four details ran into in FH-4's live run.

## Risks

- **"Thanks" in two options** splits the answer, so neither reaches 0.7 and the flow stays. FC-1 measures it, and
  D3 is the fix.
- **The rest flow answers a goodbye with its own question.** `triage` greets and asks for the email. The FC-4 live
  check watches for it; if it happens, `triage`'s description or note is the fix, not this plan's rule.
- **One more option** may pull probability from the flows. It appears only while a flow with an exit is on, and
  FS-2's 60 are in FC-1's bar.
- **A mixed message** ("thanks, and where is ZR-1002?") should switch to `order_status`, not rest. It is in FC-1.

## Progress

- [ ] FC-1 measure
- [ ] FC-2 the format
- [ ] FC-3 the switch
- [ ] FC-4 the editor, the samples and a live check

## Log

- 2026-12-02. First draft on the owner's "Plan that change": a new `closing` option for Jev, or a higher bar for
  `general`. Read before drafting: `decide`, the flow-switching plan's rule and FS-2's raw answers (13 of 13
  replies given while a flow waited scored `general` 0; side questions and closings both scored `general` 1.0).
- 2026-12-02. Rewritten after the owner's proposal (Jev sees the flow's edges) and Fable's design read: all flows
  stay options, and flows get explicit exits, rest only at first. The owner chose "Fable's: all flows + exits".
  Fable's two code claims were checked: an answer naming `rest` falls through to `KeptOnError` today, and `validate`
  refuses `forget` on an edge to rest.
