# A flow's offer follows facts written mid-turn (1 Dec 2026)

**Archived 7 Dec:** built and merged into main 2 Dec. The one open item, the live `order_status` check on a model that answers in time, moved to `2026-12-02-flow-switching.md`'s paid live run.

State: **approved 1 Dec 2026 (all five steps); built 1 Dec, merged into main 2 Dec (fast-forward).** Branch `claude/unruffled-goodall-dc8656`, cut from main at `6a0e14a`. Left: try the `order_status` case in the flow editor's test chat; then archive this plan.

## Why

A flow decides which registered tools the emitter is offered (`FlowDef::offer`) and which details are still
needed (`FlowDef::note`). `run_turn` asks once before the loop and holds the answer for the whole turn
(`crates/engine/src/turn/run.rs:172-190`, the `shortcut:` "a fact remembered mid-turn counts from the next
turn"). The flow editor's test chat showed what that costs. On the sample `order_status` flow, the customer
wrote "where is my order ZR-1002?" with their email already known. The model called `remember_fact` for
`order.number`, but `order_status` was still not offered on the next iteration, so the model told the customer it
had no access. The lookup could only run after the customer wrote again.

## How the offer reaches the model today

- `flow_offer.tools` → `Offer::flow_tools` → `legal_actions` (`legal.rs:86`) filters the registered tools. The
  engine's own actions are never narrowed.
- `flow_note` → `Compose::flow_note` → `compose_prompt` (`prompt.rs:112`) puts it first in the guidance, which is
  rendered in the user message, not the system prompt.
- Both are rebuilt every iteration from these two locals. Only the locals are fixed per turn.

## The change (`crates/engine` only, no `core` change)

1. **One helper for the read.** Move the pre-loop block into a private
   `async fn flow_view(&self, scope: &str) -> Option<FlowOffer>` in `run.rs`. It reads
   `memory.facts(scope, "")` and returns `flow.offer(&filled)`. `None` means there is no flow or the store
   failed. `flow_note` is derived from the offer with `flow.note(..)` as today. The pre-loop read and the
   mid-turn read are the same code.
2. **Recompute after a fact write.** `flow_offer` and `flow_note` become `mut`. In the loop, when the step
   returns `Step::Again`, a flow is configured, and the action that ran was `remember_fact`, `forget_fact` or
   `forget_all`, read the store again. The check uses `proposal` after the `confirm_pending` swap, so a confirmed
   `forget_all` counts too. Replace the offer and the note **only if the new offer differs**, so a write that
   unlocks nothing leaves the tools array byte for byte the same. This includes a failed write and one refused
   by the residual guard: the store didn't change, so nothing changes. The engine re-reads the store instead of
   adding the key to a set, because `remember_fact` canonicalizes the key (a spelling variant of a stored key is
   that key), so only the store knows which key was really written.
3. **A mid-turn store error keeps the previous offer.** Before the loop, an error still fails open (no flow
   narrowing), as now. Mid-turn, failing open would widen the array to every registered tool halfway through a
   turn, so the offer already shown stays.
4. **A tool hidden only by the flow is not denied.** Today, if the model proposes `order_status` before the
   detail is stored, the illegal-action branch (`run.rs:494-508`) records `Rejected IllegalAction` and inserts the
   tool into `book.denied`. `legal_actions` drops denied names first, so after an unlock the tool would stay hidden
   for the rest of the turn, and the recompute would not help. Change: when the proposal names a registered tool
   that is absent only because the current flow offer leaves it out, record the `Rejected` and the rejection line
   as now, but skip the deny. This follows the precedent of the route escalation a few lines above, which records
   the rejection without denying. The deny bought nothing here: the tool is already missing from the array, so
   denying it only matters at the moment it is unlocked.
5. **Comments.** Remove the `shortcut:` line. The pre-loop comment says the offer is computed before the loop and
   again after each fact write. Two places now count the flow as a legitimate mid-turn change to the `tools` array
   besides escalation: the `Offer::flow_tools` doc in `legal.rs`, and the "Once per turn" comment at
   `run.rs:57-62`.

## Prompt caching and the event log

- **Cache.** `offered_answer` is always true, so the emitter sends its user message as one string. The
  `cache_control` split in `crates/llm/src/emitter.rs:284-300` only applies when `ctx.answer` is `None`, which
  never happens on this path. What is left is the provider's automatic prefix cache over the system prompt and
  the `tools` array. An unlock changes the array once, so one call misses the cache, and only on a turn where the
  offer really changed. Writing a fact already moves the array today: `forget_fact` and `forget_all` leave it after
  a `remember_fact` (`legal.rs:113`). The guidance line is in the user message, which changes every iteration
  anyway (the trace grows).
- **Event log.** No new event kind. Every `ModelCall` already stores its `ContextManifest` with the tool names
  sent and the note hashes, so the log shows per call which tools were offered and whether the flow note was in
  the prompt. The flow note's hash is the literal `"flow"`, so the manifest does not say which roles were still
  missing; the note's text is not stored. That is unchanged and good enough for now.
- **Replay.** `replay.rs` builds its `EngineConfig` without a flow, so replay is unchanged. Even with one, the
  recompute is triggered by `ToolCalled`/`ToolReturned` events that are in the log, and it reads the replay's own
  store, which the replayed `remember_fact` calls fill the same way.

## Tests (`crates/engine/tests/flow.rs`, added; no existing assertion changes)

Both use the existing `city_flow()` (`echo` is offered once `user.city` is filled) and `EchoTool` (needs `text`).

1. `remembering_the_last_detail_unlocks_its_action_in_the_same_turn`: a scripted emitter calls
   `remember_fact user.city=Prague`, then `echo {text}`, then `respond_directly`. Assert:
   - call 1 has no `echo` and has the `Flow f: still needed` note first;
   - call 2 has `echo` and no `Flow ` note;
   - the turn's log has `ToolCalled echo` with an `Ok` return and no `Rejected IllegalAction`.
2. `a_tool_tried_before_its_detail_is_offered_once_the_detail_is_stored`: the emitter proposes `echo` first
   (rejected as illegal), then `remember_fact`, then `echo`, then `respond_directly`. Assert that the second `echo`
   runs (`ToolCalled echo`) and that call 3 offers it.

The existing `remembering_the_named_key_unlocks_the_action_next_turn` still passes as written, because its
assertions are about call 0 and the first call of turn 2. Its name is now narrower than the behaviour; it stays
untouched.

Commands: `cargo check -p ns-engine` and `cargo test -p ns-engine --test flow`, each with `-j 8` and its own
`--target-dir`, then `cargo fmt -p ns-engine` and `node scripts/verify.mjs`.

## Outside `crates/engine` (needs your OK)

- `docs/flows-spec.md:30` says "Held fixed for the turn … A fact remembered mid-turn counts from the next turn",
  which becomes false. It would say: recomputed after each `remember_fact`/`forget_fact`/`forget_all` in the turn;
  a store error before the loop fails open, a store error mid-turn keeps the previous offer.
- `docs/plans/README.md`: a row for this plan.

## Decision

- Step 4 (no deny for a flow-hidden tool): approved with the rest on 1 Dec.
