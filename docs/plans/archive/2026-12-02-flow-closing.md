# Flow pause: a side question leaves the flow, and the conversation can come back (2 Dec 2026)

State: **approved 2 Dec** (the owner: "One more fable review, then go, dont wait"), after two Fable reviews (both
approve with changes, all taken in). The approval covers the public items and the test changes below. FC-1 measured
on 2 Dec and missed two bars; the **amendment after FC-1** (a `closing` option for Jev, the tail clip, no hint) was
approved by the owner on 3 Dec ("Yes") and overrides the Design where they differ. Branch `flow-closing`, stacked on
`flow-handoffs`, which is stacked on `company-map`; all three merged into main 3 Dec (`9146717`, verify passed). Step ids `FC-<n>`. Rules: `CLAUDE.md`,
`docs/rust-guardrails.md`.
Related: `2026-12-02-flow-switching.md` (the switch rule this changes, and FS-2, the Jev measurement reused here),
`2026-12-02-flow-handoffs.md` (edges and the rest node; FH-4's live run found the problem; "sub-flows" in its "Not in
this plan" is the larger cousin of this).

## What the owner asked (2 Dec 2026)

1. FH-4's live run: after a back-edge forgot the order number, the customer wrote "No, that's all for now, thank
   you." Jev answered `general` at 0.93, but `returns` stayed on (`kept_waiting`), because it still waited for the
   order number. Asked "Should a confident general from Jev end a flow that still waits for a detail?", the owner
   answered "Plan that change".
2. Two drafts followed. First, a new `closing` option or a higher bar for `general`. Second, after the owner
   suggested Jev see the flow's edges and asked for Fable's view, flow-level exits. Both kept a side question asked
   mid-flow inside the flow.
3. The owner then: "if a side question comes on, the bot should move to the default flow or other related flow if
   there is any, and then he can return back". Choices:
   - Jev decides the return, nudged. Nothing returns on its own (the handoffs plan's "dont auto return").
   - The pause lasts a few turns.
4. "Review it with fable". Verdict: approve with changes. All nine required changes are in this text (see Log).

## Today (read 2 Dec)

- `FlowSet::decide` (`crates/core/src/flow.rs`):
  - a confident other flow switches, even while the flow on waits;
  - a confident `general` ends the flow on (`Ended`), unless it waits for a detail (`KeptWaiting`);
  - low confidence and errors keep what is on;
  - with no flow on, the rest flow is on (`decide_flow` maps "none" to it before asking whether it waits,
    `crates/engine/src/turn/run.rs` around 822-850). The rest flow is not one of Jev's options (`flow_options`).
- Leaving a waiting flow for another flow is already possible, but nothing remembers the flow left, so nobody asks
  again for what it still needed.
- `waiting_on` treats a store error as "waiting", so that a `general` never drops a flow on a guess (`run.rs`
  around 989-1002).
- Jev sees the last four lines of the conversation, each cut to 300 characters (`turns_before`).
- FS-2 (60 messages, raw answers in the session's temp folder):
  - 25 messages were answers to something the bot had just said. For 13 of them the flow on still waited for a
    detail, and those 13 all scored `general` = 0. The other 12 were sent with no flow waiting ("Yes.", "Na
    filtr.").
  - Side questions ("Great. Do you sell grinders?") and closings ("Ne, to je vše, hezký den.") both scored `general`
    = 1.0. Under the guard both stay inside the flow.
- Where it applies: sets of two or more flows, which today means the test chat only. Production builds no set
  (`app/src/factory.rs`: `flows: None, flow_classifier: None`). The test chat keeps its log in memory, so no stored
  log replays differently.

## Design

- **No waiting guard.** A confident `general` takes the conversation to the rest node, and a confident other flow
  switches to it, waiting or not.
  - A pending confirmation still asks Jev nothing (classifier-router D3), so "yes" to a staged action never leaves
    the flow. That path is now the only one that records `KeptWaiting`.
  - **Unknown waiting keeps, when it matters.** No core change. `waiting_on` returns `Option<bool>`. Jev is asked as
    usual. On `None`, `decide_flow` calls `decide` with `true` and with `false`: if the two differ, it records
    `KeptOnError` with the answer's probabilities and keeps `on`; otherwise it records the common result. So a store
    outage changes nothing at rest or for `Unchanged`, and never leaves a flow on a guess. Replay diverges only under
    the existing store limit.
- **Which flows are paused.** A flow is paused when it is left by Jev's switch while it still waits for a detail.
  - **The rest flow is never paused.** Leaving it is always `Switched`, waiting or not: resting is not a task, and
    the rest flow is not one of Jev's options, so it could never be resumed.
  - **A flow left by its own edge** (`HandedOff`) is not paused.
  - **A flow left with nothing missing** is not paused (`Ended` or `Switched`, as today). This is a known limit:
    "nothing missing" is not the same as "its action ran".
  - **The reason recorded** when a paused flow is left is `FlowWhy::Interrupted`.
- **One pause at a time.** A newer interruption replaces the older one.
- **The pause, kept raw by `fold`** (`crates/engine/src/state.rs`):
  - it is set or replaced by an `Interrupted` decision, naming the flow on before it. With the rest flow exempt, that
    is always the flow `decide` was given;
  - it is **cleared whenever a `FlowDecided` puts the paused flow on**, whatever the reason: Jev naming it, an edge
    handing off to it, anything else.
- **Whether a pause is live** is decided by its readers (`decide_flow`, the note, `flow_options`, the test chat),
  through one engine helper, not by `fold` (which sees neither the flow set nor which turn is being run):
  - it **expires**: an interruption at turn T keeps the pause live on turns T, T+1 and T+2, and it is gone from
    T+3. One constant, `PAUSE_TURNS = 3`, and one pure method, `Pause::live_at(turn)`;
  - **a paused flow no longer in the set** (deleted or switched off; the test chat rebuilds the set every turn)
    is no pause.
- **Coming back** is Jev's ordinary choice: the paused flow is already one of its options. The decision is a plain
  `Switched`, which clears the pause. Precedence: if the flow on also waits when Jev names the paused flow, that
  flow is `Interrupted` in turn and becomes the new pause. Two flows swap; neither is lost.
- **The nudge.** (Changed after the FC-4 live check: see "Nudge fix" below. The line now goes out only on the turn
  that paused the flow and on the turn the flow gets the last detail it needs, worded as a yes-or-no question.)
  While a pause is live, the note of whatever is on (the general bot, the rest flow or another flow) gains a line:
  - with something still missing: "The customer was in the middle of <flow id>, which still needs: <roles>. Do not
    ask for these here. If an earlier reply has not already offered it, and the customer has not declined or ended
    the conversation, offer once, briefly, to continue it.";
  - with nothing missing (a detail given meanwhile): "The customer was in the middle of <flow id>, which now has
    what it needs. Offer once to go ahead with it, unless an earlier reply already did or they declined.";
  - no description in the line: descriptions are written for Jev, and at rest the capabilities line already lists
    them;
  - the pause is re-derived from the log wherever `flow_note` is rebuilt: at the start of the turn, after
    `hand_off`, and at step h. So an edge into the paused flow drops the line in the same turn;
  - the paused flow's missing roles come from one `facts()` read of its own, made only while a pause is live (the
    general-bot path reads nothing today). If that read fails, there is no nudge. Known limit: step h
    refreshes the note only when the active flow's offer changed, so a paused flow's detail stored mid-turn leaves
    the line stale until the next turn.
- **A hint for Jev: dropped by FC-1** (D5; it brought declines back and fixed nothing). While a pause is live, the paused flow's option text
  gains "The customer was in the middle of this and was asked for: <roles>." It does not depend on the model's reply
  surviving the 300-character cut. Replay is unaffected, since answers are recorded.
- **"That's all, thank you"**: replaced by the amendment after FC-1. Jev's `closing` option takes it to rest and
  pauses nothing.
- **Replay:** `RecordedClassifier` needs no change, and `normalize` compares `why`. The pause is a pure function of
  the log. The known limit stays: "waiting" reads the store, so a fact put there outside the log can differ on
  replay.

## Decisions (owner)

| # | Question | Proposed |
|---|---|---|
| D1 | How the conversation returns | **Jev decides, nudged** (owner, 2 Dec). |
| D2 | How long a pause lasts | **Turns T to T+2** after the interruption at T (owner chose "a few turns"). |
| D3 | Depth | **One paused flow.** A stack is the sub-flows idea, left out. |
| D4 | A side question that belongs to another flow | **Switches there, as today**; the flow left is paused if it waited. |
| D5 | Jev's option hint | **Dropped** (FC-1: it brought "no thanks" back into the flow, and did not fix the cut-off offer). |

## New public items (approval needed before code)

- `FlowWhy::Interrupted`, serialized `interrupted`. Old logs never have it, so they read as before. There is no
  `Resumed`: coming back is `Switched`, and the editor labels a switch to the paused flow "resumed".
- `nscore::flow::Pause { flow: String, since: u32 }`, deriving `Clone, PartialEq, Eq, Debug` (`SessionState` derives
  them, and evolution compares folds), with `fn live_at(&self, turn: u32) -> bool`, and `PAUSE_TURNS`.
- `SessionState::paused: Option<Pause>` (`SessionState` is built only by `fold`).
- `decide` keeps its signature: it returns `Interrupted` when a non-rest flow that waits is left. The unknown
  `waiting` case is handled in the engine (see Design), with no core change.

## Existing tests this changes (approval needed)

- **Flip from `KeptWaiting` to `Interrupted`**, and the decision's `on` changes with it:
  - `crates/core/tests/flow_set.rs` (around line 174), the decide-table case "general keeps a flow that waits for a
    detail": becomes `decided(None, Interrupted)`;
  - `crates/core/tests/flow_handoff.rs` (around line 299), the case "general keeps a flow that waits": becomes
    `decided(Some("triage"), Interrupted)`.
- **`crates/engine/tests/flow_set.rs`, `general_keeps_a_flow_that_waits_and_ends_one_that_does_not`:**
  - the second decision (around line 525) flips to `(None, Interrupted)`;
  - the turn-2 assertion that the note starts "Flow weather: still needed" changes: after the interruption nothing
    is on, so the note is the capabilities line plus the nudge;
  - the turn-2 message "Oslo" (the very detail the flow asked for) becomes a side question, e.g. "Do you sell
    umbrellas?", so the test does not pin a detail reply leaving the flow as expected behaviour;
  - the name and comment are updated.
- **Unchanged:**
  - `crates/core/tests/flow_handoff.rs`, "a confident flow switches away from rest" (`triage` waiting, expects
    `Switched`), by the rest-flow exemption;
  - the two `KeptWaiting` assertions after a "yes" (`crates/engine/tests/flow_set.rs` around line 731,
    `crates/engine/tests/flow_handoff.rs` around line 617).
- **Behaviour changes, no assertion:** the replay test in `crates/engine/tests/flow_set.rs` (city unknown) records
  `Interrupted` now. It only diffs the replay, so it is a free replay check.
- If a step finds any other test affected, it stops and asks.

## Steps

### FC-1. Measure before building (Jev only, about $0.01)
Files: none committed. A script in a scratch folder, rewritten from FS-2's: four-line contexts, the engine's
`FLOW_QUESTION` and `GENERAL_OPTION`, the sample flows' real descriptions including `arrange_pickup`, the rest flow
not an option, and the new rule in its `decide`.
- **Messages:** each sent with the conversation lines the engine would give Jev (four lines, 300 characters each),
  in Czech and English. 186 calls in all:
  - **48 detail replies while a flow waits**, plus **6 mixed** ones reported apart, spread over `returns`,
    `order_status` and `arrange_pickup`:
    - order numbers and emails;
    - free-text reasons ("I just don't like it", "nechutná mi");
    - pickup dates ("Friday");
    - a bare "yes" or "no" to a flow question with nothing staged;
    - stalling ("moment, I'll find it", "ok");
    - questions about the request ("where do I find the order number?", "why do you need my email?");
    - the mixed ones: a detail plus a side question in one message.
  - **24 side questions** and **16 closings** while a flow waits.
  - **40 return messages** at rest, with `returns` paused and `order_status` and `arrange_pickup` in the set:
    **26 "continue"** ("yes", "ZR-1001", "ok let's finish it", "sure, go on with the return") and **14 "decline"**
    ("no thanks", "and do you have tea?"); sent right after the offer (turn T+1), after a reply over 300 characters
    (offer cut off), on the last live turn of the pause (T+2), and after a reply that made no offer. Only these 40
    are asked both without and with the option hint (D5): 80 calls.
  - **12 return messages after the pause ran out** (T+3, the offer no longer in Jev's four lines), without the hint,
    reported apart.
  - **FS-2's 60** are re-scored from its `results.json` under the new rule, with no calls.
- **Bars**, as the outcome of `decide` at `flow_min_confidence` 0.7, with counts:
  - detail replies: **0 of the 48** leave their flow (the 6 mixed are reported, not barred);
  - side questions and closings: at least 90% (22 of 24, 15 of 16) reach `general` at 0.7. Below that the feature
    does nothing;
  - continue messages: at least 24 of 26 end on `returns` (in the better variant); decline messages: **0 of 14** do;
  - FS-2's 60 still give the same flow after the rule, except where the guard was what kept them.
- If a bar is missed, stop and report, with no code. D5 follows the return numbers.
- **Limit**, as in FS-2: the set is written by the session that builds the change.

### FC-2. The rule (core)
Files: `crates/core/src/flow.rs`, `docs/flows-spec.md`, cases in `crates/core/tests/flow_set.rs` and
`crates/core/tests/flow_handoff.rs`, and a new `crates/core/tests/flow_pause.rs`.
- **`decide`:** `general` or another flow while a non-rest flow on waits gives `Interrupted`. Leaving the rest flow
  is `Switched`. The rest is unchanged.
- **`Pause`:** `live_at` and `PAUSE_TURNS`.
- **Doc fixes:** `KeptWaiting`'s doc now names only the confirmation path; the serialized name is unchanged.
- **Tests:**
  - a waiting flow left for rest and one left for another flow give `Interrupted`;
  - leaving a waiting rest flow gives `Switched`;
  - a flow left with nothing missing gives `Ended` or `Switched`;
  - low confidence still keeps;
  - `live_at` at T, T+2 and T+3;
  - the flipped table cases.

### FC-3. The turn (engine)
Files: `crates/engine/src/state.rs`, `crates/engine/src/turn/run.rs`, `crates/engine/tests/flow_pause.rs` (new),
and the engine test named above.
- **`fold`** keeps `paused` raw: set or replaced on `Interrupted`, cleared when a `FlowDecided` puts that flow on.
- **One engine helper** gives the live pause: `live_at(turn)` and the flow still in the set. `decide_flow`, the note,
  `flow_options` and the test chat all use it.
- **`decide_flow`:** `waiting_on` returns `Option<bool>`; on `None`, `decide` runs with both values, and a
  difference records `KeptOnError` with the probabilities, keeping `on`.
- **`flow_note`** adds the nudge, re-derived at each rebuild (start, after `hand_off`, step h), with its own
  `facts()` read when no flow is on; a failed read means no nudge. **`flow_options`** adds the hint if D5 adopts it.
- **Stale comments fixed:** `waiting_on`'s comment, the `KeptOnError` doc, the comment at `replay.rs` around line
  146, and the handoffs plan's lines on `kept_waiting` at rest (around lines 122-123 and 320-321).
- **Tests:**
  - a side question at a waiting flow goes to rest, with the nudge in the note;
  - naming the flow brings it back with its details filled, and the pause is gone;
  - a second side question keeps the pause, and so does low confidence at rest;
  - the nudge is gone on turn T+3, and naming the flow after that is a plain switch;
  - an edge handing off to the paused flow clears the pause, with no nudge;
  - returning while another flow waits swaps the pause;
  - the first turn with a waiting rest flow, and leaving it, pause nothing;
  - the nudge on all three note paths: the general bot, the rest flow, another flow;
  - the nothing-missing nudge;
  - a paused flow removed from the set is no pause;
  - a "yes" to a staged action still keeps the flow;
  - an unknown `waiting` keeps the flow. This needs a store that fails `facts()`. If wrapping `MemoryStore` in a test
    is not practical, the case is reasoned and logged, as the handoffs store-error path was;
  - one replayed session covering interrupt, return and expiry.

### FC-4. The editor and a live check (app)
Files: `app/src/admin/flows.html`, `app/src/admin/try_chat.rs`.
- **Labels:**
  - `interrupted`: "interrupted: a side question left the flow, which is paused";
  - a decision whose `on` is the flow paused before it, whatever its `why` (a return that swaps is recorded
    `Interrupted`): "resumed";
  - `kept_waiting`: "kept: waiting for the customer to confirm".
- **The test chat's state** names the pause and its last turn. The company map marks the paused flow "paused, n
  turns left", using the same `live_at`.
- **Live check** on `openai/gpt-5.6-luna`, `triage` at rest:
  - Jana in `returns`, asked for the order number, asks "do you sell decaf?": it goes to rest, is answered and
    offered once to continue;
  - a bare "yes" resumes `returns`, and "ZR-1001" completes the return;
  - a second conversation: two side questions in a row, then a return on the third turn;
  - "no thanks" to the offer: no second offer;
  - FH-4's cycle, then "No, that's all for now, thank you.": rest, no offer after the goodbye, and the pause runs
    out.

  Watch for nagging, and for `triage` asking for an email over the top. Recorded in this plan's log.

## Not in this plan

- **A stack of paused flows** (D3), and sub-flows that call another flow and come back by design.
- **Ending a flow because it is done**: the automatic return the owner ruled out (handoffs H-D9).
- **Production sets of flows:** still the flow-switching plan's D4 and D5.
- **The step limit** (5 actions) that a message carrying four details ran into in FH-4's live run.

## Risks

- **A real answer read as a side question.** Without the guard, a detail reply that Jev puts on `general` pauses the
  flow it answered. FS-2 saw none in 13. FC-1's bar is 0 of 48, harder ones included, stalling and acknowledgements
  above all (`GENERAL_OPTION` says "small talk, … thanks"). It is recoverable even then: the nudge offers to
  continue, and the details given so far stay filled.
- **A return Jev cannot place.** A bare "ZR-1001" on the third turn of a pause may split between `returns` and
  `order_status`; FS-2's one miss was this pair, at 0.64. At rest that is `KeptLowConfidence`, and `returns`' tools
  stay hidden. FC-1 measures it, and the option hint is the fix if needed.
- **Nagging.** The nudge is bounded ("once", not after a decline or a goodbye), but "once" is the model's reading of
  its own replies. The live check watches for it.
- **The rest flow's own question.** `triage` asks for an email, which may compete with the nudge in one reply. The
  fix would be `triage`'s note, not this rule.
- **A replaced pause.** An interruption of a second waiting flow drops the first pause. Its details stay, and Jev can
  still switch back, but nobody offers to.

## Progress

- [x] FC-1 measure: run 2 Dec, **two bars missed** (closings, continue); re-tested on a fresh set the same day; a
  `closing` option and a tail clip proposed; the owner approved them 3 Dec
- [x] FC-2 the rule: done 3 Dec (`ns-core` tests and clippy pass; the full verify runs with FC-3, since the engine
  test it flips lands there)
- [x] FC-3 the turn: done 3 Dec (verify passed)
- [x] FC-4 the editor and a live check: built 3 Dec (verify passed); the live check found two problems with the
  nudge (see Log)
- [x] Nudge fix (owner: "Fix", 3 Dec): once enforced in code, a yes-or-no question; Jev rerun and a second live
  check pass; verify passed. The five changed test assertions were accepted by the owner on 3 Dec
  ("accept"; see Log)

## Log

- 2026-12-02. First draft on the owner's "Plan that change": a new `closing` option for Jev, or a higher bar for
  `general`.
- 2026-12-02. Second draft after the owner's idea (Jev sees the flow's edges) and Fable's design read: all flows stay
  options, and flows get explicit exits to rest. The owner picked it.
- 2026-12-02. Third draft on the owner's "if a side question comes on, the bot should move to the default flow or
  other related flow … and then he can return back": the guard goes, and the flow left is paused with a nudge. The
  owner chose: Jev decides the return, nudged; a few turns.
- 2026-12-02. Fable's review of the third draft (code read, nothing run): approve with changes. Taken in, all nine:
  1. the rest flow is never paused (the sample `triage` waits for an email, so the rule as written would have paused
     it and recorded the wrong flow);
  2. the test list completed: the note assertion and the "Oslo" message in the engine test, and the
     away-from-rest case stated as unchanged;
  3. the pause is cleared whenever its flow is on (an edge into it included), and `Resumed` and `decide_resuming`
     are dropped, with precedence as a swap;
  4. an unknown `waiting` keeps the flow;
  5. the window is exact (T to T+2), with `Pause`, `live_at` and `PAUSE_TURNS` listed;
  6. FC-1 reworked: 128 messages, three flows, bars on `decide` at 0.7 with counts, clipped and later-turn returns,
     and the option hint as a measured variant;
  7. the nudge rewritten: no description, no collecting, a bounded offer, a line for "nothing missing";
  8. missing tests added, and the live check extended;
  9. stale docs, the label and comments listed.

  The FS-2 count was reconciled: 25 answers, 13 of them with the flow waiting.
- 2026-12-02. Fable's second review (code read, nothing run): approve with changes; seven of the nine were resolved,
  two partly. Taken in:
  1. `fold` keeps the pause raw; expiry and the set check move to one engine helper its readers share (`fold` has
     about ten callers and sees neither the set nor the turn being run);
  2. the nudge is re-derived wherever the note is rebuilt, with its own `facts()` read on the general-bot path;
  3. unknown `waiting`: `Option<bool>`, `decide` run both ways, `KeptOnError` only when the two differ;
  4. the three flipped tests name their new `on` values;
  5. `Pause`'s derives;
  6. FC-1's counts and bars made exact (186 calls), FS-2's 60 re-scored without calls;
  7. "resumed" keys on the decision's `on`, since a swap is recorded `Interrupted`.

  The owner then approved: "One more fable review, then go, dont wait".
- 2026-12-02. FC-1 run (186 calls per run, about $0.005 each; script and raw answers in the session's temp folder,
  `fc1/`). **The plan as written misses two bars**, so no code was started:

  | Bar | As planned (today's `GENERAL_OPTION`, head clip) | Bar |
  |---|---|---|
  | detail replies leaving their flow | 0 of 48 | 0 |
  | side questions reaching `general` ≥ 0.7 | 22 of 24 | 22 |
  | closings reaching `general` ≥ 0.7 | **10 of 16** | 15 |
  | continue messages back on `returns` (no hint / hint) | **22 of 26** / 22 of 26 | 24 |
  | decline messages back on `returns` (no hint / hint) | 0 of 14 / **2 of 14** | 0 |
  | FS-2's 60, re-asked in the engine's shape | 60 of 60 | 60 |

  - The bars that guard against harm held (no detail reply left its flow, no decline resumed without the hint).
    The misses fall back to today's behaviour: a missed closing stays in its flow, a missed continue stays at rest.
  - Closings missed: "never mind, I'll sort it out later" and "Nechte to být, ozvu se později" went to `returns`
    (0.84, 0.62), "Už je to jedno, díky" and "Nic, už nic nepotřebuju" to `arrange_pickup` (0.88, 0.8), "Forget it,
    thanks anyway" to `general` 0.66, "Dobře, díky, nashle" split 0.44/0.56.
  - Continue missed: a bare "yes"/"ano" after a reply over 300 characters (the offer, at its end, is cut off by the
    head clip; `general` 0.82-0.84 even with the hint), and a bare "yes"/"ano" at T+2, where the last reply asked
    nothing (`general` 0.62-0.72).
  - **D5, the hint:** it did not help. It brought "no thanks"/"ne, díky" back into `returns` (0.71-0.73) and did not
    fix the cut-off offer.
  - Report only: after the pause runs out (T+3), a bare "ZR-1001" switches to `order_status` at about 0.85 (today's
    behaviour too).
  - **Variants tried afterwards (not approved, tuned on this same set):**
    - clipping each line from its tail (keeps the offer): continue 24 of 26, everything else as planned;
    - `general` reworded with "goodbyes, the customer dropping or putting off what they were doing" plus the tail
      clip: closings 14 of 16, but 2 of 48 detail replies left ("hang on", "hmm moment");
    - `general` reworded with "goodbyes or the customer saying they need nothing more" plus the tail clip: run 1
      passed every bar (closings 15 of 16, continue 24 of 26, detail 0, decline 0, FS-2 60 of 60); run 2 missed two
      by one (closings 14 of 16, continue 23 of 26 without the hint). Jev's answers vary between runs, and this
      wording sits on the bar.
  - Stopped here, as FC-1 says, for the owner's call: build as planned and accept the two misses as fallbacks; amend
    the plan to the reworded `general` and the tail clip, checked first on repeated runs and a fresh set not used for
    tuning; or rethink closings.
- 2026-12-02. The owner: "1 then 3" (re-test the variant, then rethink closings). A **fresh set** was written before
  any of these runs and used for no tuning: 24 detail replies (stalling-heavy), 12 side questions, 24 closings, 40
  returns (26 continue, 14 decline; after the offer, after a long reply, at T+2, after no offer), on new
  conversations. No hint in any run (D5: dropped). Three candidates, each run several times (Jev's answers vary):

  | | Detail left (0) | Side ≥ 0.7 | Closings ≥ 0.7 | Continue back | Decline back (0) |
  |---|---|---|---|---|---|
  | As planned, fresh set, 1 run | 0 of 24 | 11 of 12 | **10 of 24** | 24 of 26 | **2 of 14** |
  | Reworded `general` + tail clip, first set, 4 runs | 0 of 48 | 22 of 24 | 15, 14, 15, 15 of 16 | 24, 23, 24, 23 of 26 | 0 of 14 |
  | the same, fresh set, 3 runs | 0 of 24 | 11 of 12 | **18, 18, 17 of 24** | 26 of 26 | 0 of 14 |
  | `closing` option + tail clip, first set, 3 runs | 0 of 48 | 21, 21, 22 of 24 | 14, 14, 14 of 16 | 23, 23, 23 of 26 | 0 of 14 |
  | the same, fresh set, 3 runs | 0 of 24 | 11 of 12 | **23, 23, 22 of 24** | 26 of 26 | 0 of 14 |

  - **The plan as written fails a harm bar on the fresh set**: "not now" / "teď ne" right after the offer brought
    `returns` back (0.73, 0.8).
  - **The reworded `general` does not generalize**: tuned on the first set's closings, it reached 17-18 of 24 fresh
    ones ("nah, it's fine, I'll keep it", "let's leave it for now", "vyřeším to jindy" stayed in their flow).
  - **The tail clip is what fixes continue**: every fresh continue message came back in every run with it; without
    it, "yes please" after a long reply did not (0.41, 0.58).
  - **A separate `closing` option** (Jev's text: "The customer ends the conversation or drops what they were doing:
    a goodbye, "that's all", "never mind", "forget it", "I'll sort it out later".", with `general` unchanged) did
    best on the fresh closings, 22-23 of 24. Its wording quotes phrases from the first set, so only the fresh
    numbers count as held out. Across all six runs: no side question, detail reply or continue message at the pause
    had `closing` on top; declines split between `closing` (38) and `general` (42); the only stray was "ok let's
    finish it" after the pause had run out (0.63-0.72). FS-2's 60, re-asked with it: 60 of 60.
  - Pooled per run (first set and fresh): closings 37, 37, 36 of 40 (90-93%); continue 49 of 52; side 32-33 of 36
    (89-92%); detail 0 of 72; decline 0 of 28. On the first set alone, closings (14 of 16) and continue (23 of 26)
    stay one under their bars in every run. The steady misses: "Dobře, díky, nashle" and "Už je to jedno, díky"
    (split between `closing` and the flow, about 0.5 each), and a bare "yes"/"ano" at T+2 after a reply that asked
    nothing.
  - Cost of all re-test runs: about $0.035. Scripts and answers: the session's temp folder, `fc1/`.
  - Proposed amendment below. The owner approved it on 3 Dec: "Yes".

## Amendment after FC-1 (approved by the owner, 3 Dec)

- **A `closing` option for Jev**, beside `general`, with the text above. A confident `closing` leads to rest like
  `general`, but **pauses nothing**: the flow left is `Ended`, so there is no nudge and no offer after a goodbye or a
  "never mind". A confident `general` still pauses a waiting flow (`Interrupted`). At rest, `closing` changes nothing.
  This replaces the plan's "'That's all' needs no rule of its own".
- **`turns_before` keeps the last 300 characters of a line, not the first** (only flow switching reads it), so an
  offer at the end of a long reply reaches Jev.
- **No option hint** (D5).
- **New public item:** `nscore::flow::CLOSING` (`"closing"`), a reserved id like `GENERAL` and `REST`: `FlowSet::new`
  refuses a flow under it (`ReservedFlowId`), and so does the editor's save check.
- **Bars, restated for the build:** the harm bars (detail 0, decline 0) held in every run with this design; closings
  and continue meet 90% pooled, not on the first set alone. The misses fall back to today's behaviour.
- **Tests added on top of FC-2/FC-3's lists:** `closing` from a waiting flow ends it with no pause and no nudge;
  `closing` at rest keeps the rest flow; `closing` while a pause is live clears nothing by itself (the pause runs
  out), and the nudge's bounds stop the offer; a flow id `closing` is refused; `turns_before` keeps a long line's
  tail.
- 2026-12-03. FC-2 built: `decide` returns `Interrupted` when a non-rest flow that waits is left, `closing` ends a
  flow with nothing paused; `CLOSING`, `Pause`, `PAUSE_TURNS` and `FlowWhy::Interrupted` added; the two approved core
  flips made; `crates/core/tests/flow_pause.rs` added; `docs/flows-spec.md` updated.
- 2026-12-03. FC-3 built: `fold` keeps `paused` raw; `SessionState::live_pause` is the one helper its readers use;
  `waiting_on` returns `Option<bool>` and `decide_flow` runs `decide` both ways when it is unknown; the nudge
  (`pause_nudge`, its own `facts()` read only while a pause is live) is rebuilt with the note at the start, after a
  handoff and at step h; Jev gets the `closing` option; `turns_before` keeps each line's last 300 characters; the
  stale comments fixed (`waiting_on`, `KeptOnError`, `replay.rs`, the handoffs plan). Tests: the approved engine flip
  (`general_interrupts_a_flow_that_waits_and_ends_one_that_does_not`, "Do you sell umbrellas?", the note is the
  capabilities line plus the nudge), and `crates/engine/tests/flow_pause.rs` (10 cases, three of them replayed).
  **Two assertions not on the approved list changed**, both only by the new option's key: the classifier's option
  list in `crates/engine/tests/flow_set.rs` (`a_confident_answer_switches_a_flow_on_and_its_tool_is_offered`) and
  `crates/engine/tests/flow_handoff.rs` (`the_rest_flow_is_on_at_the_start_and_keeps_the_general_bot_s_tools`) now
  include `closing`. That is the approved `closing` option itself; nothing else in them changed.
- 2026-12-03. FC-4 built: the labels (`interrupted`, "resumed" keyed on the paused flow coming back, `kept_waiting` as
  "waiting for the customer to confirm", `ended` as "nothing paused"); each test-chat decision carries `resumed`,
  and the turn carries `paused` (flow, since, last turn, turns left), shown on the company map ("paused, n turns
  left") and in the turn's summary line; the editor's save check refuses a flow named `closing`. Tests:
  `a_paused_flow_is_shown_and_its_return_is_marked_resumed`, `a_flow_named_closing_is_refused`.
- 2026-12-03. FC-4 live check, `openai/gpt-5.6-luna`, `triage` at rest, Jev live, four conversations (driver and
  output in the session's temp folder, `fc4live/`). **What worked:**
  - every side question ("do you sell decaf?", "Do you ship to Slovakia?", "Do you sell gift cards?") went to rest
    at `general` 1.0, recorded `interrupted`, answered there, with `returns` paused;
  - a message carrying the details brought `returns` back at 1.0, marked resumed, and the return went on to its
    confirmation, the handoff to `arrange_pickup` and the booking;
  - FH-4's cycle ended with "No, that's all for now, thank you." at `closing` 1.0: `ended`, at rest, a plain goodbye
    and no offer. The case that started this plan is fixed;
  - no detail reply left its flow, and `triage` did not ask for an email over the top of a paused return.

  **Two problems, both in the nudge:**
  1. **The offer is a statement, so a bare "yes" does not resume.** The model offered "I can also continue helping
     with your return whenever you're ready." Jana's "yes" then scored `general` 0.83 (`returns` 0.16) and stayed at
     rest, and the reply was another "Sure, we can continue whenever you're ready", with no question: the nudge says
     "Do not ask for these here". FC-1's continue messages followed explicit questions that named the detail ("Shall
     we continue with your return? Just send me the order number."), so its 24 of 26 does not cover the offer the
     nudge actually produces.
  2. **"Offer once" is not kept.** Petr: offered on the side-question turn and again on the next side question, with
     no decline between. Eva: offered, answered "no thanks" (Jev: `closing` 0.92, at rest `unchanged`, the pause
     untouched), then offered again on the next side question ("If you'd like to continue with your return, I can
     help with that too."). The model ignores the bound whether or not the customer declined.
  - Stopped here for the owner's call; no fix made.

## Nudge fix (owner: "Fix", 3 Dec)

The owner picked "enforce once in code" from the three options after the live check.

- **When:** the nudge goes out only on the turn that paused the flow (`Pause::since`), and once more on the turn the
  paused flow gets the last detail it needs (it needed something when the turn began and needs nothing after a fact
  write). Never on other turns, whatever the model would do. A flow that was already complete when a turn began is
  not offered again.
- **How it reads:** a yes-or-no question, so a bare "yes" reads as an answer to it. Still missing: "The customer was
  in the middle of <flow>, which still needs: <roles>. Do not ask for these here. After answering, unless they said
  they do not want to go on, ask whether they want to continue with it, as one short yes-or-no question." Nothing
  missing: "... which now has what it needs. After answering, ask whether they want to go ahead with it now, as one
  short yes-or-no question."
- **Step h** now rebuilds the note when only the nudge changed: a fact write that completes a paused flow need not
  change the offer of the flow on. The tools array still changes only when the offer does.
- No new public item; `PausedNeeds` is private to `turn/run.rs`.

## Log (continued)

- 2026-12-03. Nudge fix, Jev rerun (`fc5-offer.mjs` in the session's temp folder `fc1/`, 48 calls, $0.0015). A side
  question answered, then an offer, then the customer's reply; the engine's options with `closing` and the tail clip.
  Offers written by hand, so the live check covers the model's own wording:
  - yes-or-no question offers (English and Czech, short and long replies, "still needs" and "has what it needs"):
    "yes", "yes please", "sure", "ok", "ano", "jo", "ano, prosím", "dobře" brought `returns` back **28 of 28**. The
    weak spot: "ok" after the long English reply scored exactly 0.70, the bar;
  - the statement the live check produced ("I can also continue helping with your return whenever you're ready."):
    **1 of 4**, which is the failure seen live;
  - declines ("no thanks", "not now", "ne, díky", "teď ne"): **0 of 16** came back, all at `closing`.
- 2026-12-03. Nudge fix built in `crates/engine/src/turn/run.rs` (`paused_needs`, `pause_nudge` with what the pause
  needed at the turn's start, step h). `docs/flows-spec.md` updated. **Existing assertions changed** (committed
  before the owner's OK; the owner chose the behaviour, not these edits), all in `crates/engine/tests/flow_pause.rs`
  from FC-3:
  1. `a_side_question_pauses_the_flow_and_naming_it_brings_it_back`: the expected nudge text is the new wording;
  2. `the_pause_holds_through_side_questions_and_low_confidence_then_runs_out`, renamed
     `the_pause_is_offered_once_and_holds_through_side_questions_then_runs_out`: turns 3 and 4 expected a nudge
     (`is_some`), now none; that the pause still holds on turn 4 and has run out on turn 5 is checked through
     `live_pause` instead of the nudge; turn 2 now asserts the offer;
  3. `the_nudge_says_when_the_paused_flow_has_what_it_needs` (city stored between turns, nudge expected) is
     replaced by `a_paused_flow_complete_before_the_turn_is_not_offered_again` (same setup, no nudge expected) and
     `the_nudge_offers_again_once_on_the_turn_the_paused_flow_gets_what_it_needs` (city remembered inside the turn:
     the new "has what it needs" line after the write, none on the next turn, replayed).
  The test emitter's queue now carries arguments, so a turn can remember a fact. The two option-list assertions from
  FC-3 (`closing` added) are still waiting for the owner's OK too.
- 2026-12-03. Nudge fix, second live check (`fc4live/run2.txt`, same driver, model and set). All three failures are
  gone:
  - Jana: the side-question reply ended "Would you like to continue with your return?"; "yes" scored `returns` 0.99,
    resumed, and the bot asked for the order number; the return went on to confirmation and the pickup handoff;
  - Petr: offered on the side question; the next side question (opening hours) got no offer; the details brought
    `returns` back, resumed;
  - Eva: offered; "no thanks" scored `closing` 0.95; the next side question got no offer;
  - the cycle took another path this run (the model said ZR-1002 was not delivered yet) but nothing in it was
    paused, and "No, that's all for now, thank you." ended at `closing` 1.0 again.
  verify passed (fmt, check-deps, lint-debt 13 of 13, clippy, test; cargo-deny not installed).
- 2026-12-03. The owner accepted all five changed assertions ("accept"): the two option lists from FC-3
  (`closing` added, `crates/engine/tests/flow_set.rs` and `crates/engine/tests/flow_handoff.rs`) and the three nudge
  tests in `crates/engine/tests/flow_pause.rs` listed above. Nothing on this branch waits for the owner now.
- 2026-12-03. FC-1 ticked: its measurement is done, and the amendment the owner approved settles its two missed
  bars. On the owner's "Yes, merge them", `flow-closing` (with `flow-handoffs` and `company-map` under it) was
  merged into main (`9146717`); verify passed on main. Every step is done, so this plan moves to `archive/`.
