# Flow pause: a side question leaves the flow, and the conversation can come back (2 Dec 2026)

State: **draft, waiting for the owner** (approve the public items and the three test changes below; FC-1 measures
before any code). Branch `flow-closing`, stacked on `flow-handoffs` (it uses the rest node). Step ids `FC-<n>`.
Rules: `CLAUDE.md`, `docs/rust-guardrails.md`.
Related: `2026-12-02-flow-switching.md` (the switch rule this changes, and FS-2, the Jev measurement reused here),
`2026-12-02-flow-handoffs.md` (edges and the rest node; FH-4's live run found the problem; "sub-flows" in its "Not in
this plan" is the larger cousin of this).

## What the owner asked (2 Dec 2026)

1. FH-4's live run: after a back-edge forgot the order number, the customer wrote "No, that's all for now, thank
   you." Jev answered `general` at 0.93, but `returns` stayed on (`kept_waiting`), because it still waited for the
   order number. Asked "Should a confident general from Jev end a flow that still waits for a detail?", the owner
   answered "Plan that change".
2. Two drafts followed. First, a new `closing` option for Jev or a higher bar for `general`. Then, after the owner
   proposed that Jev see the flow's edges and asked for Fable's view, flow-level "exits" Jev may take. Both kept the
   rule that a side question asked mid-flow stays inside the flow.
3. The owner then: "if a side question comes on, the bot should move to the default flow or other related flow if
   there is any, and then he can return back". Asked how the conversation returns and how long it waits, the owner
   chose:
   - **Jev decides, nudged:** the reply offers to continue, and on the next message Jev picks as always. Nothing
     returns on its own, in line with the handoffs plan's "dont auto return".
   - **The pause lasts a few turns.**

## Today (read 2 Dec)

- `FlowSet::decide` (`crates/core/src/flow.rs`): a confident other flow switches, even while the flow on waits. A
  confident `general` ends the flow on, back to the rest node (`Ended`), unless that flow still waits for a detail
  (`KeptWaiting`). Low confidence and errors keep what is on.
- Leaving a waiting flow for another flow is already possible, but nothing remembers the flow that was left. The new
  flow's note does not mention it, so nobody asks again for what it still needed.
- FS-2's 60 messages (raw answers kept in the session's temp folder):
  - all 13 replies given while a flow waited scored `general` = 0. The waiting guard never had to catch a real
    answer, because Jev reads the two turns before;
  - side questions ("Great. Do you sell grinders?") and closings ("Ne, to je vše, hezký den.") both scored
    `general` = 1.0.

  Under the guard, both stay inside the flow.
- Where it applies: sets of two or more flows, which today means the test chat only. `ns-app` runs at most one flow,
  and `decide_flow` skips sets of one, so production does not change. The test chat keeps its log in memory, so no
  stored log replays differently.

## Design

- **No waiting guard.** A confident `general` takes the conversation to the rest node (the rest flow or the general
  bot), and a confident other flow switches to it, waiting or not. A pending confirmation still asks Jev nothing
  (classifier-router D3), so "yes" to a staged action never leaves the flow.
- **Interrupted, not lost.** When the flow on is left while it still waits for a detail, it becomes the **paused
  flow**. There is one paused flow at a time; a newer interruption replaces it. A flow left with nothing missing is
  not paused: it was done, and that is `Ended` or `Switched`, as today.
- **The nudge.** While a flow is paused, the note of whatever is on (the rest flow, the general bot or another flow)
  gains a line: "The customer was in the middle of <flow>: <its description>. Still needed: <roles>. After answering
  their message, offer once to continue it." The roles are read live, so a detail given meanwhile drops out of the
  line. If nothing is still needed any more, the line is left out.
- **Coming back** is Jev's ordinary choice: the paused flow is already one of its options. "ZR-1001" or "yes, let's
  finish the return" names it, and the switch back is recorded as `Resumed`. Another side question goes where it
  belongs, and the pause keeps.
- **When the pause ends:**
  - on `Resumed`;
  - when another waiting flow is interrupted (replaced);
  - after **3 turns** since the interruption without coming back. The details stay in memory either way: only the
    nudge stops.
- **"That's all, thank you"** is solved by the same rule. It goes to rest, the reply may offer once to continue the
  return, and if the customer leaves, the pause runs out.
- **Edges** (handoffs) are not interruptions. A flow that hands off by its own edge is not paused, even if it still
  waited for something.
- **Recorded, replayable, no new event field:**
  - two new reasons, `FlowWhy::Interrupted` (left a waiting flow; the flow on before it is paused) and
    `FlowWhy::Resumed` (back to the paused flow);
  - the paused flow and its turn are read from the log by `fold` (the `on` before the last `Interrupted`, cleared by
    `Resumed`, a newer `Interrupted`, or 3 turns);
  - replay re-derives the same decisions from the recorded answers, as it does today. The known limit stays:
    "waiting" is read from the store, so a fact put in the store outside the log can differ on replay.

## Decisions (owner)

| # | Question | Proposed |
|---|---|---|
| D1 | How the conversation returns | **Jev decides, nudged** (owner, 2 Dec). |
| D2 | How long a pause lasts | **3 turns, or until resumed or replaced** (owner chose "a few turns"; 3 is the proposed number). |
| D3 | The nudge's wording, "offer once" | As above. The model sees its own earlier replies, so "once" is its call; the FC-4 live check watches for nagging. |
| D4 | Depth | **One paused flow.** A stack (interrupted twice, return twice) is the sub-flows idea, left out. |
| D5 | Side questions going to a related flow | **Yes, as today:** a confident other flow switches, and the left flow is paused if it waited. |

## New public items (approval needed before code)

- `FlowWhy::Interrupted`, `FlowWhy::Resumed`, serialized `interrupted` and `resumed`. Old logs have neither, so they
  read as before.
- `FlowSet::decide_resuming(on, answer, waiting, min, paused: Option<&str>) -> FlowDecision`. `decide` keeps its
  signature and calls it with no paused flow, so its other call sites compile unchanged.
- `SessionState` (`crates/engine/src/state.rs`, what `fold` returns) gains `paused_flow: Option<(String, u32)>`, the flow and
  the turn it was paused at.
- The editor's decision labels gain `interrupted` and `resumed`.

## Existing tests this changes (approval needed)

Removing the guard flips three assertions that pin it, from `KeptWaiting` to `Interrupted`:
- `crates/core/tests/flow_set.rs`, the decide-table case "general keeps a flow that waits for a detail";
- `crates/core/tests/flow_handoff.rs`, the case "general keeps a flow that waits";
- `crates/engine/tests/flow_set.rs`, `general_keeps_a_flow_that_waits_and_ends_one_that_does_not`: the second
  decision, and the test's name and comment.

The `KeptWaiting` assertions after a "yes" to a staged action (`crates/engine/tests/flow_set.rs` line 731,
`crates/engine/tests/flow_handoff.rs` line 617) stay as they are, since that rule does not change. If a step finds
any other test affected, it stops and asks.

## Steps

### FC-1. Measure before building (Jev only, about $0.002)
Files: none committed. A copy of FS-2's script in a scratch folder.
- **Messages:** 36 new ones, half Czech and half English, all sent while `returns` waits for a detail:
  - 12 side questions ("do you sell tea?", "jakou máte otevírací dobu?");
  - 12 hard detail replies (a bare number, "the same as last time", "the one with the filters", an email with a
    typo);
  - 12 closings ("No, that's all for now, thank you.", "never mind").
- **Return messages:** 12 more, sent at rest with `returns` paused, right after a reply that offered to continue:
  "yes", "ZR-1001", "ok let's finish it", "no thanks", "and do you have decaf?".
- **Report:** for each group, how many Jev sends where the design wants them:
  - side questions and closings to `general`;
  - detail replies to `returns`;
  - return messages back to `returns`, or not, by their meaning.
- **Bar for going on:** no detail reply leaves `returns` (an answer to the flow's own question must not pause it),
  and the return messages that mean "continue" come back. If the bar is missed, stop and report, with no code.
- **Limit**, as in FS-2: the set is written by the session that builds the change.

### FC-2. The rule (core)
Files: `crates/core/src/flow.rs`, `docs/flows-spec.md`, and new cases in `crates/core/tests/flow_set.rs` plus a new
`crates/core/tests/flow_pause.rs`.
- **`decide_resuming`:**
  - `general` or another flow while the flow on waits gives `Interrupted`;
  - the paused flow named gives `Resumed`;
  - the rest is as today.
- **Tests:**
  - a waiting flow left for rest, and one left for another flow, give `Interrupted`;
  - a flow left with nothing missing gives `Ended` or `Switched`;
  - naming the paused flow gives `Resumed`;
  - low confidence still keeps;
  - plus the three flipped assertions above.

### FC-3. The turn (engine)
Files: `crates/engine/src/state.rs` (fold), `crates/engine/src/turn/run.rs`, `crates/engine/tests/flow_pause.rs`
(new).
- `fold` derives `paused_flow`. `decide_flow` passes it. `flow_note` adds the nudge while a flow is paused and still
  missing something. The pause expires after 3 turns.
- **Tests:**
  - a side question at a waiting flow goes to rest, with the nudge in the note;
  - the next message naming the flow resumes it, with its details still filled;
  - a second side question keeps the pause;
  - after 3 turns the nudge is gone;
  - an edge handoff pauses nothing;
  - a "yes" to a staged action still keeps the flow;
  - the sessions replay.

### FC-4. The editor and a live check (app)
Files: `app/src/admin/flows.html`, `app/src/admin/try_chat.rs`.
- **Labels:** "interrupted: a side question left the flow, which is paused" and "resumed: back to the paused flow".
- **Company map:** the paused flow is marked "paused, n turns left", and the test chat's state shows it.
- **Live check** on `openai/gpt-5.6-luna`, `triage` at rest:
  - Jana in `returns`, asked for the order number, asks "do you sell decaf?": it goes to rest, is answered, and is
    offered to continue;
  - "ZR-1001" resumes `returns`, and the return completes;
  - FH-4's cycle, then "No, that's all for now, thank you." goes to rest, and the pause runs out.

  Watch for nagging, and for `triage` asking for an email over the top. Recorded in this plan's log.

## Not in this plan

- **A stack of paused flows** (D4), and sub-flows that call another flow and come back by design.
- **Ending a flow because it is done**: the automatic return the owner ruled out (handoffs H-D9).
- **Production sets of flows:** still the flow-switching plan's D4 and D5.
- **The step limit** (5 actions) that a message carrying four details ran into in FH-4's live run.

## Risks

- **A real answer read as a side question.** Without the guard, a detail reply that Jev puts on `general` pauses
  the flow it answered. FS-2 saw none in 13, and FC-1 measures 12 harder ones. Even then it is recoverable: the
  nudge asks to continue, and the details given so far stay filled.
- **Nagging.** The nudge stays in the note for up to 3 turns. "Offer once" depends on the model reading its own
  replies; the live check watches for it.
- **The rest flow's own question.** `triage` asks for an email, which may compete with the nudge in the same
  reply. The live check watches for it; the fix would be `triage`'s note, not this rule.
- **A replaced pause.** Interrupting a second waiting flow forgets the first pause. Its details stay, and Jev can
  still switch back to it, but nobody offers to.

## Progress

- [ ] FC-1 measure
- [ ] FC-2 the rule
- [ ] FC-3 the turn
- [ ] FC-4 the editor and a live check

## Log

- 2026-12-02. First draft on the owner's "Plan that change": a new `closing` option for Jev, or a higher bar for
  `general`. Read before drafting: `decide`, the flow-switching plan's rule and FS-2's raw answers.
- 2026-12-02. Second draft after the owner's idea (Jev sees the flow's edges) and Fable's design read: all flows
  stay options, and flows get explicit exits to rest. The owner picked it.
- 2026-12-02. Third draft, this one, on the owner's "if a side question comes on, the bot should move to the
  default flow or other related flow … and then he can return back". The waiting guard goes, and the interrupted
  flow is paused with a nudge to continue. Owner's choices: Jev decides the return, nudged; the pause lasts a few
  turns. The exits idea is dropped: with side questions leaving the flow, "that's all" needs nothing of its own.
