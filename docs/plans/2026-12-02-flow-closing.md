# Flow pause: a side question leaves the flow, and the conversation can come back (2 Dec 2026)

State: **draft, reviewed by Fable (approve with changes, all taken in), waiting for the owner**. To approve: the
public items and the test changes below. FC-1 measures before any code. Branch `flow-closing`, stacked on
`flow-handoffs`, which is stacked on `company-map`; none is in `main` yet. Step ids `FC-<n>`. Rules: `CLAUDE.md`,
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
  - **Unknown waiting keeps.** If the store cannot say whether the flow on waits, the turn keeps what is on and
    records `KeptOnError`, as the switch did for a slow classifier. It does not leave the flow on a guess.
- **Which flows are paused.** A flow is paused when it is left by Jev's switch while it still waits for a detail.
  - **The rest flow is never paused.** Leaving it is always `Switched`, waiting or not: resting is not a task, and
    the rest flow is not one of Jev's options, so it could never be resumed.
  - **A flow left by its own edge** (`HandedOff`) is not paused.
  - **A flow left with nothing missing** is not paused (`Ended` or `Switched`, as today). This is a known limit:
    "nothing missing" is not the same as "its action ran".
  - **The reason recorded** when a paused flow is left is `FlowWhy::Interrupted`.
- **One pause at a time.** A newer interruption replaces the older one.
- **The pause, derived from the log by `fold`** (`crates/engine/src/state.rs`):
  - it is set by an `Interrupted` decision, naming the flow on before it. With the rest flow exempt, that is always
    the flow `decide` was given;
  - it is **cleared whenever a `FlowDecided` puts the paused flow on**, whatever the reason: Jev naming it, an edge
    handing off to it, anything else;
  - it **expires**: an interruption at turn T keeps the pause live on turns T, T+1 and T+2, and it is gone from
    T+3. One constant, `PAUSE_TURNS = 3`, and one pure method decide that for `fold`, the engine and the editor;
  - **a paused flow no longer in the set** (deleted or switched off; the test chat rebuilds the set every turn)
    is no pause.
- **Coming back** is Jev's ordinary choice: the paused flow is already one of its options. The decision is a plain
  `Switched`, which clears the pause. Precedence: if the flow on also waits when Jev names the paused flow, that
  flow is `Interrupted` in turn and becomes the new pause. Two flows swap; neither is lost.
- **The nudge.** While a pause is live, the note of whatever is on (the general bot, the rest flow or another flow)
  gains a line:
  - with something still missing: "The customer was in the middle of <flow id>, which still needs: <roles>. Do not
    ask for these here. If an earlier reply has not already offered it, and the customer has not declined or ended
    the conversation, offer once, briefly, to continue it.";
  - with nothing missing (a detail given meanwhile): "The customer was in the middle of <flow id>, which now has
    what it needs. Offer once to go ahead with it, unless an earlier reply already did or they declined.";
  - no description in the line: descriptions are written for Jev, and at rest the capabilities line already lists
    them;
  - the missing roles come from the same `facts()` read the offer uses. Known limit: step h refreshes the note only
    when the active flow's offer changed, so a paused flow's detail stored mid-turn leaves the line stale until the
    next turn.
- **A hint for Jev (adopted only if FC-1 shows it helps).** While a pause is live, the paused flow's option text
  gains "The customer was in the middle of this and was asked for: <roles>." It does not depend on the model's reply
  surviving the 300-character cut. Replay is unaffected, since answers are recorded.
- **"That's all, thank you"** needs no rule of its own. It goes to rest, the nudge's bounds stop an offer after a
  goodbye, and the pause runs out.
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
| D5 | Jev's option hint | **Decided by FC-1's numbers.** |

## New public items (approval needed before code)

- `FlowWhy::Interrupted`, serialized `interrupted`. Old logs never have it, so they read as before. There is no
  `Resumed`: coming back is `Switched`, and the editor labels a switch to the paused flow "resumed".
- `nscore::flow::Pause { flow: String, since: u32 }` with `fn live_at(&self, turn: u32) -> bool`, and `PAUSE_TURNS`.
- `SessionState::paused: Option<Pause>` (`SessionState` is built only by `fold`).
- `decide` keeps its signature: it returns `Interrupted` when a non-rest flow that waits is left. If the unknown
  `waiting` case needs a third state in core, FC-2 reports the signature change before making it.

## Existing tests this changes (approval needed)

- **Flip from `KeptWaiting` to `Interrupted`:**
  - `crates/core/tests/flow_set.rs`, the decide-table case "general keeps a flow that waits for a detail";
  - `crates/core/tests/flow_handoff.rs`, the case "general keeps a flow that waits".
- **`crates/engine/tests/flow_set.rs`, `general_keeps_a_flow_that_waits_and_ends_one_that_does_not`:**
  - the second decision flips to `Interrupted`;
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
Files: none committed. A copy of FS-2's script in a scratch folder.
- **Messages:** each sent with the conversation lines the engine would give Jev (four lines, 300 characters each),
  in Czech and English. 128 in all:
  - **48 detail replies while a flow waits**, spread over `returns`, `order_status` and `arrange_pickup`:
    - order numbers and emails;
    - free-text reasons ("I just don't like it", "nechutná mi");
    - pickup dates ("Friday");
    - a bare "yes" or "no" to a flow question with nothing staged;
    - stalling ("moment, I'll find it", "ok");
    - questions about the request ("where do I find the order number?", "why do you need my email?");
    - a detail plus a side question in one message, reported apart.
  - **24 side questions** and **16 closings** while a flow waits.
  - **40 return messages** at rest, with `returns` paused and `order_status` in the set:
    - "continue" ones: "yes", "ZR-1001", "ok let's finish it";
    - "decline" ones: "no thanks", "and do you have decaf?";
    - sent right after the offer, after a reply over 300 characters (offer cut off), on the second and on the third
      turn of the pause, and after a reply that made no offer.

    Each is asked without and with the option hint (D5).
- **Bars**, as the outcome of `decide` at `flow_min_confidence` 0.7, with counts:
  - detail replies: **0 of the 48** (excluding the mixed ones) leave their flow;
  - side questions and closings: at least 90% reach `general` at 0.7. Below that the feature does nothing;
  - continue messages: at least 90% end on `returns` (in the better variant); decline messages: **0** do;
  - FS-2's 60 still give the same flow after the rule.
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
- **`fold`** derives `paused`: set on `Interrupted`, cleared when the paused flow is on, expired by `live_at`, and
  dropped if the flow is not in the set.
- **`decide_flow`:** an unknown `waiting` records `KeptOnError`, without leaving the flow.
- **`flow_note`** adds the nudge, from the same `facts()` read. **`flow_options`** adds the hint if D5 adopts it.
- **Stale comments fixed:** `waiting_on`'s comment, and the handoffs plan's lines on `kept_waiting` at rest (around
  lines 122-123 and 320-321).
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
  - a `switched` onto the paused flow: "resumed";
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

- [ ] FC-1 measure
- [ ] FC-2 the rule
- [ ] FC-3 the turn
- [ ] FC-4 the editor and a live check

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
