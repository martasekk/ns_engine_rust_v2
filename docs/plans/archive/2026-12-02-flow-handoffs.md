# Flow handoffs: the company's flows as a graph (2 Dec 2026)

State: **approved 2 Dec** (all decisions as proposed, the new public items, the two test changes, Q1 as proposed).
Branch `flow-handoffs`, stacked on `company-map`; both merged into main 3 Dec (`9146717`, verify passed) with `flow-closing`. Step ids `FH-<n>`. Rules:
`CLAUDE.md`, `docs/rust-guardrails.md`.
Related: `2026-12-02-flow-switching.md` (the switch this extends: `FlowDecided`, its replay rule, D4 and D5),
`2026-12-01-flow-offer-mid-turn.md` (the mid-turn offer recompute this reuses), `2026-11-26-flow-editor-fixes.md`
section 8 (the company map, which will draw the graph).

## What the owner asked (2 Dec 2026)

1. "What if I wanted to chain the flows to make them more complex, could I do that". Told that flows connect today
   only through the Jev switch and shared memory, and offered a handoff ("a flow names the flow that comes after it")
   before sub-flows (a flow that calls another and comes back), the owner answered: "Yes, plan handoffs".
2. "i would like handoffs, that could be chained like a graph, so later flows could point to earlier". The handoffs
   form a **directed graph**; a later flow may lead back to an earlier one; cycles are allowed.
3. "add conditional edges probably, and also i need something like a default resting state". Asked what the
   resting state means, the owner chose: the company picks its **rest node** (the general bot by default, or one of
   its flows), and edges can point to it. **No automatic return**: a flow that has done its job stays on until an
   edge or Jev moves the conversation ("dont auto return").

## Today (read 2 Dec)

- At the start of a turn, before any emitter call, `decide_flow` (`crates/engine/src/turn/run.rs`) asks Jev which
  mode the message is about, applies `FlowSet::decide`, and appends `FlowDecided { on, why, probabilities }`. It
  runs only for a set of **two or more** flows; with one, `active_flow` falls back to `set.sole()`, and with no set
  to `cfg.flow`. Jev's options are `general` ("small talk, greetings, thanks…") plus every flow of the set
  (`flow_options`). With no flow on, the general bot answers: `general_offer` (registered tools no flow names) and
  the "Besides general questions, this assistant handles" line (`FlowSet::capabilities`).
- Production (`ns-app`) runs at most one flow, as `cfg.flow` with `flows: None` (`app/src/factory.rs`), checked with
  `FlowDef::validate` only. `FlowSet::new` is called only by the test chat (`app/src/admin/try_chat.rs`), which
  builds a set of the open flow alone (shared library) or of the company's flows, and reads the company's config
  (`config.toml` with `tenants/<id>.toml` over it).
- Inside the turn, after every `remember_fact` / `forget_fact` / `forget_all`, step h asks `flow_view` again. A tool
  a fact just unlocked is offered on the next iteration of the same turn (flow-offer-mid-turn plan).
- `flow_view` and `waiting_on` read the scope's facts and keep only their keys. A `Fact` also carries its `value`
  (`serde_json::Value`, `crates/core/src/action.rs`); `remember_fact` writes strings.
- Replay (`crates/engine/src/replay.rs`) rebuilds emissions from `Proposed` events only, re-makes `forget_fact`
  calls itself (their returns are treated as synthetic), replays a tool error's `kind`, reads Jev's answers back from
  the `FlowDecided` events that carry probabilities (or `KeptOnError`), and compares each event's `on` and `why`.
- Flows share details only through memory. Their `actions[].writes`, `write_scope` and `$out:` references are kept
  in the file, but v2 does not act on them.
- Tool answers are prose. `ToolOutcome::Ok` means only "the tool did not return a `ToolError`"
  (`crates/engine/src/turn/tools.rs`); `ToolError` has one variant with a free `kind` string, and matching a kind is
  an existing precedent (`"bad_args"`, `crates/evolution/src/mine.rs`). The sample shop returns its refusals as
  `Ok` text: `request_return` answers "only a delivered order can be returned" with `Ok`.
- `max_iterations` is 5 (`crates/engine/src/turn/config.rs`), and the repeat gate refuses an identical call twice in
  one turn (`run.rs`).
- `Guard::IntentIs` never holds: the engine has no intent (`docs/flows-spec.md`).

## How it would behave

### Where it applies

Edges and the rest node act **only when the turn runs a set of two or more flows**, the same test `decide_flow`
uses. A flow run alone (production today, a set of one in the shared library's test chat) keeps its edges in the
file, and they do nothing: no `FlowDecided`, nothing forgotten, no capabilities line. Production is unchanged (H-D7).

### Edges

- **An edge sits on an action**, in a list, in order:
  ```json
  "then": [
    {"on": "refused", "to": "rest"},
    {"when": {"when": "role_is", "value": {"role": "resolution", "any_of": ["exchange"]}}, "to": "exchange"},
    {"to": "arrange_pickup"}
  ]
  ```
- **What fires one.** After a tool returns, the engine looks at the flow on: its actions on that component whose own
  `when` holds, in file order, and each one's edges in order. It takes **the first edge whose conditions all hold**:
  - `on`: what the tool did. `done` (the default: it returned `Ok`) or `refused` (it returned the error kind
    `refused`, H-D1). Any other error fires nothing.
  - `when`: optionally one guard over the stored details: `roles_filled`, `role_missing`, or the new `role_is`, which
    holds when a detail's value is one of a list (below). `role_is` is allowed only on edges.
  - No edge holds: no switch, the flow stays on.
- **The switch** happens **inside the turn, right after the tool returns**: the engine forgets the edge's `forget`
  roles, appends `FlowDecided { on, why: HandedOff, probabilities: {} }`, flushes the log, and recomputes the offer
  and the "still needed" line as step h does. The same reply can say "Your return is opened. To book the courier I
  need a pickup date."
- **Back-edges and cycles.** `to` may be any other flow, including an earlier one, or `rest`. A self-edge is refused.
  A cycle is not an error, and a turn cannot spin around one: every step costs a tool call, the repeat gate refuses
  the same call twice in a turn, and a turn has at most 5 iterations.
- **Clearing on the way back.** An edge may list roles of the target to forget as it fires (`"forget":
  ["order_number"]`). Memory is shared, so without this a back-edge would re-enter a flow with everything filled and
  offer its tools at once. The earlier flow then asks for that detail again.

### `role_is`

- **Matching.** Text values are trimmed and lowercased (Unicode, so Czech works) on both sides. Numbers and booleans
  compare by their JSON text (`42`, `true`). Null, arrays and objects never match. An empty `any_of` is refused.
- **Getting the value right.** The model writes details as free text, so a Czech customer's "výměna" would never
  match `exchange`. For every role a `role_is` reads, the flow's "still needed" line and the `remember_fact`
  guidance name the allowed values ("resolution: one of refund, exchange"), so the model stores one of them. When
  the stored value matches none, the trace says which edge's condition failed and why.

### The rest node

- **What it is.** The node the conversation sits on when no other flow is on. By default the general bot, as today.
  A company may name one of its flows instead, in its config: `[library] rest_flow = "triage"` in
  `tenants/<id>.toml` (H-D8). A name that is missing or switched off is a warning, and the general bot rests.
- **When it is on.** Whenever a decision would leave no flow on: the first turn of a conversation, Jev's `ended`
  (the customer moved on and the flow needs nothing), and an edge `to: "rest"`. `decide_flow` treats "no flow on" as
  "the rest flow is on" before it asks whether the flow is waiting, so the first turn's reason is right.
- **Jev.** The rest flow is **not** one of Jev's options: it is reached through `general`, whose meaning becomes "the
  rest node". So a "thanks, bye" cannot split between `general` and a greeting `triage` flow and miss the threshold.
  A recorded answer that names the rest flow (an older log) counts as `general`.
- **While resting on a flow**, the turn is offered that flow's tools **plus** the tools the general bot gets today
  (registered tools no flow names), and shown that flow's "still needed" line plus the capabilities line, which
  leaves the rest flow out of its own list. A company with a rest flow loses nothing the general bot could do.
- **No automatic return.** A flow whose last action succeeded and that has no edge stays on. It leaves only by an
  edge, or when Jev switches to another flow or ends it (`general` with nothing needed).
- `to: "rest"` lets a flow say "back to the start" without naming which flow that is, so changing the rest node does
  not mean editing every flow. `rest` becomes a reserved id, like `general`. An edge `to: "rest"` on the rest flow
  itself is inert, with a warning.

### Determinism

Jev is not asked for an edge. The tool outcome (and a refusal's `kind`) is recorded, the details a condition reads
are rebuilt by replay from the replayed `remember_fact` calls, and the forgets are recorded `forget_fact` calls that
replay re-makes. The rest node changes only what `FlowSet::decide` returns, which replay re-runs. Edge decisions
carry no probabilities, so `RecordedClassifier` skips them. Only `replay.rs`'s doc comment needs a line. Jev still
decides at the start of each turn from the last `FlowDecided`; a flow handed to usually still needs a detail, so a
confident `general` kept it on (`kept_waiting`). Since 3 Dec (`2026-12-02-flow-closing.md`) it leaves the flow,
which is paused and offered back (`interrupted`).

### What a condition cannot see (a stated limit)

A condition sees whether the tool **acted or refused** (`on`) and **what the customer has told us** (details in
memory). It cannot read **values from the tool's answer**, because tool answers are prose and never reach memory.
"After `check_order`, if the order is delivered → `returns`" is not expressible; "after `open_return`, if it was
refused → `rest`" is. Reading values from a tool's answer needs `writes` / `$out:` (a tool's structured output stored
as details), which the format has fields for and v2 ignores: the natural next plan.

## Decisions to take (owner)

| # | Question | Proposed |
|---|---|---|
| H-D1 | A tool that refuses but answers `Ok` | **Acting tools report a refusal as the error kind `refused`** (one `nscore` constant). The sample shop's `request_return` (and the new pickup tools) return it when they do not act; the model still sees the text. This is what makes `on: "refused"` possible. It changes an existing sample tool and its existing test (`a_return_opens_only_for_a_delivered_order_and_only_in_this_shop` asserts the refusal text from an `Ok` call), so it needs the owner's explicit OK. It is the only test in the workspace that relies on a refusal answering `Ok` (searched 2 Dec). Lookups (`find_customer`, `order_status`) keep answering "not found" as `Ok`. The rule for future real tools: a tool that changes something returns `refused` when it did not change it |
| H-D2 | Where an edge lives | On the action (`actions[].then`). Renaming an action cannot break it, and the inspector edits it where the action is |
| H-D3 | Conditions | Several edges per action, in order, first that holds wins. Each may test the outcome (`done` / `refused`) and one guard over details, with a new `role_is` (edges only). Values from a tool's answer are out (stated limit) |
| H-D4 | When the switch takes effect | Inside the turn, right after the tool returns. From the next turn would be simpler, but the reply would speak for a flow that has already finished |
| H-D5 | `forget` on an edge | Yes, a list of the target's roles. Not allowed on an edge to `rest` (the rest flow can change) |
| H-D6 | An edge to a missing or switched-off flow, or a `forget` role the target lacks | Not an error: the edge is inert, and the editor and the test chat show a warning (`FlowSet::warnings`). `FlowSet::new` stays lenient, so one dangling edge does not stop the company's test chat. A self-edge is refused by `validate` |
| H-D7 | Production | Unchanged: `ns-app` runs at most one flow (flow-switching D5), so edges and the rest node do nothing there, and the graph runs in the test chat only. Running a graph in production needs lifting D5 for such sets, but no hosted Jev: "Not in this plan" |
| H-D8 | Where the rest node is chosen | **A company setting**, `[library] rest_flow = "<flow id>"` in `tenants/<id>.toml`, next to `[library] flow`. One value, so there can never be two rest flows. The first draft's per-flow flag was dropped after review: flow versions are never overwritten, so "clear the flag on the others" meant writing new versions of flows the owner did not open |
| H-D9 | Return to rest when a flow is done | No (owner, 2 Dec). Only an edge `to: "rest"` or Jev's `ended` returns there |

## New public items (approval needed before code)

In `nscore`:
- `flow::Handoff { pub on: EdgeOn, pub when: Option<Guard>, pub to: String, pub forget: Vec<String> }` (serde,
  `Clone`, `PartialEq`, `Eq`, `Debug`; `on`, `when` and `forget` are left out of the JSON at their defaults).
- `flow::EdgeOn { Done, Refused }` (serialised `done`, `refused`; default `Done`).
- `flow::ActionDecl::then: Vec<Handoff>`, `#[serde(default, skip_serializing_if = "Vec::is_empty")]`.
- `flow::Guard::RoleIs { role: String, any_of: Vec<String> }` (serialised `role_is`). `guard_holds` and `offer` keep
  their signatures: `role_is` is refused in `actions[].when`, and `guard_holds` returns false for it.
- `flow::FlowDef::edge_after(&self, component: &str, outcome: EdgeOn, details: &BTreeMap<String,
  serde_json::Value>) -> Option<&Handoff>`.
- `flow::FlowSet::with_rest(self, rest: Option<String>) -> Self` and `FlowSet::rest(&self) -> Option<&FlowDef>`;
  `decide` returns the rest flow where it returns no flow today; `capabilities` leaves the rest flow out.
  `general_offer` is unchanged: the rest flow's tools stay flow tools, so its gates still hold while resting.
- `flow::REST` (`"rest"`), a reserved id like `GENERAL`; `FlowError::ReservedFlowId` also for `rest` (refused by
  `FlowSet::new`, as `general` is today).
- `flow::FlowWhy::HandedOff` (serialised `handed_off`).
- `FlowError::HandoffToItself { action }`, `FlowError::ForgetOnRest { action }`, `FlowError::RoleIsOnAction
  { action }`, `FlowError::EmptyAnyOf { action }`, and `UnknownRole` now also for edge guards (all from `validate`);
  warnings from `FlowSet::warnings(&self) -> Vec<FlowError>`: `HandoffToUnknownFlow { from, action,
  to }` (missing or switched off), `HandoffForgetsUnknownRole { from, action, to, role }`, `UnknownRestFlow { id }`,
  `RestToRest { action }`.
- `REFUSED` (`"refused"`), the `ToolError::Failed` kind for a tool that did not act (`crates/core/src/traits.rs`).

Outside `nscore`:
- `components_std::sample_shop::SAMPLE_TOOL_NAMES` grows from `[&str; 3]` to `[&str; 5]` (FH-4).
- `app`: `LibrarySection::rest_flow: Option<String>` (the binary's config, not a library type).

No new crate, dependency or trait.

## Steps

Each step ends with `node scripts/verify.mjs` passing.

### FH-1. The format (core, and the callers that must compile)
Files: `crates/core/src/flow.rs`, `crates/core/src/traits.rs` (`REFUSED`), `crates/core/tests/flow.rs`,
`crates/core/tests/flow_set.rs`, `docs/flows-spec.md`, `app/src/admin/try_chat.rs` (`guard_text` gains a
`role_is` arm, nothing else).
- The items above. `decide` maps "no flow" to the rest flow; with the rest flow on and Jev saying `general` with
  nothing needed, the answer is `unchanged`, not `ended`; an answer naming the rest flow counts as `general`.
- `conflicting_writers` treats a `role_is` edge as able to hold (it reads no values), so it stays conservative.
- **Existing test touched:** the one `ActionDecl { … }` literal (`crates/core/tests/flow.rs`) gains `then: vec![]`.
  No assertion changes; it needs the owner's OK all the same (rule: never edit an existing test without asking).
- Tests:
  - every fixture and both sample flows read and write back to the same JSON value (the existing test compares
    values, not bytes);
  - a flow with edges (with and without `on`, `when`, `forget`) round-trips;
  - refused by `validate`: a self-edge, `forget` on an edge to `rest`, `role_is` in an action's `when`, an empty
    `any_of`, an edge guard naming an unknown role; refused by `FlowSet::new`: a flow with id `rest`; accepted: a
    cycle A → B → A;
  - `edge_after`: first holding edge wins; `refused` only matches a refusal; actions in file order, then edges;
    `role_is` with text (trim, Unicode case), a number, a boolean, null and an object; no edge holds gives `None`;
  - `decide` with a rest flow: first turn, `ended`, a switch away and back, Jev's error keeps the flow on, an answer
    split between `general` and another flow;
  - `capabilities` and `general_offer` leave the rest flow out;
  - `warnings`: missing target, switched-off target, unknown `forget` role, unknown rest flow, `rest` → `rest`.

### FH-2. The turn loop and replay (engine)
Files: `crates/engine/src/turn/run.rs`, `crates/engine/src/turn/tools.rs` (to hand back the outcome),
`crates/engine/src/replay.rs` (doc comment), `crates/engine/src/turn/config.rs` (the set's rest flow), a new
`crates/engine/tests/flow_handoff.rs`; the test chat's `WHY` labels in `app/src/admin/flows.html` (`handed_off`,
and the two that say "general" read "rest" when a rest flow is set), so the trace reads right before FH-3.
- Every new behaviour is behind "a set of two or more flows".
- `run_tool` tells the loop how the call it just made ended: `Ok`, refused, another error, or not run (today
  `Step::Again` covers all of them). A confirmed action counts: after `confirm_pending` the proposal is the staged
  tool.
- `decided` becomes owned and mutable for the rest of the turn.
- `decide_flow`: "no flow on" becomes the rest flow before `waiting_on`; the rest flow is left out of
  `flow_options`; the `NoClassifier` and pending-confirmation paths put the rest flow on where they would leave none.
- After a call that ended `Ok` or refused: `edge_after(component, outcome, details)` on the flow on; if it gives an
  edge whose target the set holds (or `rest`):
  1. for each `forget` role, resolved through the target's `roles`, call `memory.forget_fact` and append
     `ToolCalled forget_fact` / `ToolReturned`, always, whether or not something was stored. No `Rejected`, no miss
     count, nothing in `book`: the builtin's miss path is not reused;
  2. append `FlowDecided { on: target, why: HandedOff }` (the flow, the rest flow, or none when the general bot
     rests) and flush the log, so a crash in the next emitter call does not lose the switch after the side effect;
  3. set `decided`, recompute `flow_offer` and `flow_note`.
  A store error while reading details: no handoff, the flow stays on, as step h keeps what was shown. A store error
  on a forget: that forget's `Err` return is recorded, the forgets before it stay done, and there is no handoff.
  Replay cannot reproduce a store error, as today.
- Resting on a flow: the offer adds `general_offer`'s tools, and the note adds the capabilities line.
- `flow_note` names the allowed values of every role a `role_is` of the flow on reads.
- Tests, with scripted emitters and tools:
  1. a successful call hands off, and the next emitter call in the same turn is offered the new flow's tools and
     note;
  2. a refused call takes the `refused` edge; another error hands off nothing;
  3. `role_is` picks the second edge; no edge holds and the flow stays on;
  4. an edge of an action whose `when` does not hold never fires; an edge of a flow that is not on never fires;
  5. a back-edge with `forget`: the detail is gone, the earlier flow asks for it again, its tool is not offered
     until it is given; one `forget` role was never filled, and the turn goes on without a rejection;
  6. `to: "rest"` with a rest flow puts that flow on, offered its tools and the general bot's; with none, the general
     bot;
  7. a rest flow is on at the first turn, with the right reason, and after Jev's `ended`; a flow that has done its
     job and has no edge stays on (no automatic return); Jev's options leave the rest flow out;
  8. a confirmed action hands off;
  9. edges, including `to: "rest"`, and a rest flow named in the config do nothing for `cfg.flow` alone, for a set of
     one, and for a set without the target: no `FlowDecided`, nothing forgotten, no capabilities line;
  10. a store error at handoff time keeps the flow on;
  11. the departed flow's tool proposed after the handoff is not offered, and the turn ends as it does today when
      iterations run out;
  12. the note names the allowed values of a role a `role_is` reads;
  13. the sessions of tests 1, 2, 3, 5, 6 and 7 replay with no divergence.

### FH-3. The editor, the test chat and the map (app)
Files: `app/src/admin/flows.html`, `app/src/admin/try_chat.rs`, `app/src/admin/flows.rs` (warnings on save),
`app/src/config.rs` and `app/src/admin/schema.rs` (`rest_flow`), `app/src/admin/page.html` (the company page's
field).
- Company page: "rest node", a list of the company's flows plus "general bot". `ns-app` reads the field and ignores
  it (H-D7).
- Inspector: each action gets an ordered list "then": per edge, when (`done` / `refused`), an optional condition on a
  detail (filled, missing, is one of), the target (`rest` or one of the company's other flows), the target's roles
  to forget; up and down to reorder. Action guards do not offer `role_is`.
- The lane map shows a fourth lane, "then", only when a flow has an edge.
- Saving shows `FlowSet::warnings` and allows the save. A back-edge that forgets nothing gets a warning too
  ("returns will find every detail filled").
- The test chat response keeps its `flow` field (the turn's first decision, read by the page and asserted by
  existing tests) and gains a `decisions` list with every `FlowDecided` of the turn. Its `before` view and
  `/api/try/state` show the rest flow before the first decision.
- Company map: the rest node is drawn where the general bot is today (the general bot, or the rest flow, marked
  "rest"). An arrow from flow to flow, labelled with the action and, when not plain, the condition ("after
  open_return, if refused"). A back-edge (to a flow drawn to its left) is a curve under the columns. An edge to
  `rest` points at the rest node. A lit turn draws the edge that fired in the switch's colour. An inert edge
  (dangling target) is dashed. A refusal reads "refused", not "failed".
- Tests: a flow with edges saved through the editor's save endpoint and read back keeps them (the page edits each
  action object in place, so `then` should survive; this pins it). `try_chat` tests where a scripted turn hands off
  (the response's `decisions` lists the new flow), where a back-edge clears a detail, and where a rest flow named in
  the company config is on at the first turn. The headless Edge check (not committed) is extended for the inspector
  list, the company field, the lane, the arrows and the rest node.

### FH-4. A sample graph and a live check
Files: `crates/components-std/src/sample_shop.rs`, `app/src/admin/sample_flows/` (new `arrange_pickup.json` and
`triage.json`, edges added to `returns.json`).
- As in Q1:
  - `book_pickup` and `cancel_pickup` sample tools that return `refused` when they do not act;
  - an `arrange_pickup` sample flow and a `triage` sample flow (greets, asks for the email, then leaves the topic to
    Jev);
  - edges: `returns` —after `open_return`, if refused→ `rest`; —if `resolution` is `exchange`→ `rest` (no exchange
    flow in the samples; the edge shows the condition; `returns` gains an optional role `resolution` →
    `return.resolution`, not required); —otherwise→ `arrange_pickup`. `arrange_pickup` —after
    `cancel_pickup`, forgetting `order_number`→ `returns` (back-edge); —after `book_pickup`→ `rest`.
- The sample flows are seeded only into a company that has none of that name, so a company that already loaded
  them does not get the edges on `returns`. The editor's "load samples" says so; reloading is the owner's choice.
  Loading them does not set `rest_flow`; the owner picks `triage` on the company page.
- Live run in the test chat on a paid model the owner names, with `triage` as the rest node: a first turn at rest,
  one refused return, the `role_is` edge, then the cycle once, then back to rest. Recorded in this plan's log.

## Not in this plan

- **Conditions on values from a tool's answer** (`writes`, `$out:`): see "What a condition cannot see".
- **Edges on other tool errors** (timeouts, bad arguments), and edges on a fact write.
- **Automatic return to rest** when a flow is done (H-D9).
- **Edges the model chooses** through a new built-in tool. Jev already handles a change of topic.
- **Production graphs.** A set run by `ns-app`. The next plan if the graph proves useful.
- **Sub-flows.** A flow that calls another and comes back needs a stack of flows on. Only if edges are not enough.
- **Reminders**, which start a turn with no message (`follow_up_ms`): a separate plan.
- **The one-company-per-instance cleanup** (architecture-cleanup plan, log of 2 Dec). The graph does not depend on it;
  if `[library]` moves, `rest_flow` moves with it.

## Open questions

- **Q1.** The sample graph for FH-4, as above (two new tools, two new flows). A smaller one: `book_pickup` only and
  no back-edge or `triage` in the samples; FH-2's scripted tests still cover them, but nothing would run them live.

## Risks

- **The tools array changes mid-turn for a second reason.** Prompt caching already tolerates step h's change; a
  handoff is at most one more change per tool call.
- **A model that keeps proposing the departed flow's tool.** A tool hidden by the flow is not denied, it is just not
  run (`run.rs`), so such a model spends the rest of the turn's iterations and ends on the existing "ran out of steps"
  reply. FH-2 test 11 pins that behaviour; step h has the same shape.
- **A back-edge without `forget`** re-enters a flow with its details filled. The editor warns; it does not refuse.
- **`role_is` and free text.** Naming the allowed values in the note makes a match likely, not certain. A miss
  falls through to the next edge, and the trace says why.
- **A rest flow that never stops needing a detail** answers every `general` at rest (`unchanged`; this line said
  `kept_waiting` until 3 Dec, which the code never recorded at rest), which is the point of resting there; a confident other flow still
  switches away, and the rest flow is never paused.
- **Not checked by either review:** whether `crates/evolution/src/mine.rs` or trace readers assume every
  `ToolCalled` follows a `Proposed`; `turn/prompt.rs`, for where the combined note lands. Engine-made calls already
  exist (Deep-tier recall in `run.rs`), so probably fine; FH-2 reads them first and names any change in its report.
- **`decided` becoming mutable** touches the part of `run.rs` that the architecture cleanup will later split. The
  change is kept to the variable and one branch after `run_tool`.

## Progress

- [x] FH-1 the format (2 Dec; verify passed, 1,551 tests)
- [x] FH-2 the turn loop and replay (2 Dec; verify passed, 1,561 tests)
- [x] FH-3 the editor, the test chat and the map (2 Dec; verify passed, 1,567 tests)
- [x] FH-4 a sample graph and a live check (2 Dec; verify passed, 1,571 tests; live run on openai/gpt-5.6-luna)

## Log

- 2026-12-02. Drafted on the owner's "Yes, plan handoffs", after the company map (`company-map`, not merged).
- 2026-12-02. Widened to a graph on the owner's "handoffs that could be chained like a graph, so later flows could
  point to earlier": back-edges and cycles allowed, `forget` on an edge.
- 2026-12-02. First review (code read, nothing run): rework. Taken in: the edge moved onto the action; a refusal that
  answers `Ok` would fire an edge (H-D1); the one-visit-per-turn rule dropped; `FlowSet::new` stays lenient and edges
  are inert without their target; the engine's forgets do not reuse the builtin's miss path; flush after the switch;
  value, not byte, round-trip; `intent_is` not offered.
- 2026-12-02. On the owner's "add conditional edges probably, and also i need something like a default resting
  state": ordered edges per action with `on` and a guard, a new `role_is`; a rest node; no automatic return (owner).
- 2026-12-02. Second review: approve with changes. Taken in: the rest flow is not one of Jev's options (a split
  answer would have kept a finished flow on); edges and the rest node act only for sets of two or more, like
  `decide_flow`; FH-1 names the app call site it breaks and the one test literal it touches; `role_is` defined per
  value type, refused on actions, and its allowed values named in the note; a rest flow keeps the general bot's tools
  and is left out of its own capabilities line; the rest node moved from a per-flow flag to a company setting;
  `REFUSED` as one constant; the test chat's `flow` field kept and a `decisions` list added; edge order across
  actions and a store error on a forget stated.
- 2026-12-02. Approved by the owner as proposed ("Approve, start FH-1"): H-D1 to H-D9, the new public items, both
  test changes, Q1 as proposed. Branch `flow-handoffs` cut from `company-map`.
- 2026-12-02. FH-1 done: the format, validation, `edge_after`, the rest node in `FlowSet` and `decide`, `REFUSED`,
  warnings; tests in a new `crates/core/tests/flow_handoff.rs` (10 tests), the one `ActionDecl` literal in
  `tests/flow.rs` given `then: vec![]`, `guard_text` in `try_chat.rs` given a `role_is` arm; `docs/flows-spec.md`
  updated. Two changes from the plan text, both smaller: `FlowSet::warnings` takes no argument (the set already
  knows which flows it holds), and `general_offer` does not leave the rest flow out (leaving it out would have
  offered the rest flow's tools past its own gates). `conflicting_writers` needed no change: it reads action gates
  only, and `role_is` is refused there. `node scripts/verify.mjs`: all steps passed in 132 s, 1,551 tests, 0 failed.
- 2026-12-02. FH-2 done in `crates/engine/src/turn/run.rs`: `decide_flow` treats no flow on as the rest flow before
  asking whether it waits, and leaves the rest flow out of Jev's options; resting on a flow adds the general bot's
  tools and the capabilities line; after a registered tool returns, `hand_off` fires the flow on's edge (forgets
  recorded as `forget_fact` calls, `FlowDecided { HandedOff }`, flush), then the offer and note are recomputed; a
  flow with `role_is` edges gets a line naming the values they look for. All of it only for sets of two or more.
  Replay needed only a doc line. The editor's decision labels gained `handed_off`; `ended` and `no_classifier` no
  longer say "general". Tests: `crates/engine/tests/flow_handoff.rs`, 10 tests, 6 of them replayed with no
  divergence. Differences from the plan text: the outcome is read from the turn's last `ToolReturned` instead of
  changing `run_tool` (`tools.rs` and `config.rs` untouched: the rest flow travels in the `FlowSet`); the allowed
  values are named in the flow's note only, not also in `remember_fact`'s description; plan tests 3 (an action's
  gate, a flow not on) and 10 (a store error at handoff time) are not engine tests: the first two cannot be reached
  through the loop (the tool is not offered) and are covered in core, and the store has no failure double. The
  miner and trace readers pair calls by event id, not by proposal, so engine-made forgets need nothing there.
  `node scripts/verify.mjs`: all steps passed in 98 s, 1,561 tests, 0 failed.
- 2026-12-02. Review of FH-1 and FH-2 (code read, nothing run): ship with one fix. Taken in: an engine test for the
  rest flow on a turn with no classifier (the only path that depends on `decide_flow` putting the rest flow on
  itself; checked by deleting that line, which fails the new test); the warnings and `flows-spec.md` now say that a
  matching edge whose target is missing still wins, so nothing switches and later edges are not tried; two filters
  that repeated a check and a copy of `registered_names` removed from `run.rs`. From its plan gaps: a flow named
  `general` or `rest` is now refused at the editor's check and save (it would have made the company's whole set
  refuse to load). Not taken: the trace does not say which edge's `role_is` failed and why (plan, `role_is`); no
  step owned it, and the lane and map show each edge's condition. Reported to the owner, not fixed (outside this
  plan): a confirmed call whose tool name a learned alias fixed when it was staged can reach the `expect` in
  `tools.rs`.
- 2026-12-02. FH-3 done. `[library] rest_flow` in `config.rs`, on the company page as a text field
  (`schema.rs`), read only by the test chat. The inspector's "then" list; a "Then" lane; save warnings
  (`FlowSet::warnings`, plus a loop on which no edge forgets anything). The test chat: `rest`, `decisions`, a
  `refused` step, the rest flow on before the first decision. The company map: the rest node marked (the general
  bot, or the rest flow, which then carries the general bot's tools), each flow's edges listed in its box,
  handoff arrows between modes, lit when they fired this turn and dashed when inert; the trace's summary names each
  handoff. Tests: an edge survives a save and a load, a reserved id is refused, the loop warning, and in
  `try_chat` the rest flow on at the first turn, an edge handing off with `decisions` listing it, and a back-edge
  clearing a detail. A headless Edge check (not committed; stubbed API, a scripted turn) passed 18 of 18; its
  screenshot caught the general bot's tools still drawn from the general bot when a rest flow holds them; fixed.
  `node scripts/verify.mjs`: all steps passed in 168 s, 1,567 tests, 0 failed. Differences from the
  plan text: the company page field is free text, not a list of flows (the schema has no field whose choices come
  from the company's flows; a wrong name draws the `UnknownRestFlow` warning at save and on the map); edge labels
  are lines in the flow's box, not text on the arrow; flows stack in one column, so a handoff down the column
  curves on the left and one back up on the right, instead of a curve under the columns; `/api/try/setup` names
  `rest` only when one is set, which leaves its existing test's whole-object assertion as it was.
- 2026-12-02. FH-4 started on the owner's "Start FH-4". Beyond the approved `request_return` test, four existing
  assertions pin the sample inventory (the tools' side effects, `/api/try/setup`'s tool list, the seeded flow list,
  a company chat's flow list); the owner approved updating them ("Update all four"), still as exact checks. The
  owner asked whether Jev could make the tool calls: no, Jev answers a choice with probabilities and generates no
  arguments or reply; a Jev-picked tool with arguments from memory would be its own plan. Model for the live run
  picked on the owner's "pick a cheap one": `openai/gpt-5.6-luna` on OpenRouter.
- 2026-12-02. FH-4 done. The sample shop has `book_pickup` and `cancel_pickup` (reversible), and its three changing
  tools answer `refused` when they do not act (no order, another customer's order, wrong state, a pickup already
  booked or none to cancel). Sample flows `arrange_pickup` and `triage`; `returns` gains the optional role
  `resolution` and the edges of the plan. The editor's "load sample flows" says which flows it kept as they were and
  that `triage` becomes the rest node on the company page. Tests: the pickup tools, refusals, the sample graph with
  no warnings, and a test-chat run of the real samples where a refused, an opened and an exchange return each take
  their edge.
  Live run (test chat over HTTP from a scratch folder with its own config, `NS_PROVIDER=openrouter`, Jev on, `triage`
  at rest; two customers, 11 turns): the first turn rests on `triage`; a shipped order's return is refused and goes
  back to rest; an opened return goes on to `arrange_pickup`; booking goes to rest; Jev switches to `arrange_pickup`
  for "cancel that pickup", and the cancel edge goes back to `returns` forgetting the order number; an exchange takes
  the `role_is` edge to rest. The first run found a bug in FH-2's value hint: "store it as exactly one of the values
  listed" made the model store `exchange` (the only value listed) for "money back", so the return went to rest
  instead of the pickup. The hint now says to store a value only when the wish is one of those listed; the second
  run stored nothing for "money back" and took the pickup edge. Seen and not changed: "that's all, thank you" after
  the cycle stays on `returns` (`kept_waiting`, Jev said general at 0.93), because the cycle forgot the order number
  and a flow that waits for a detail is kept (flow-switching design; no automatic return, H-D9); a first message
  carrying four details spent the engine's 5 actions on four `remember_fact` calls and a status check and ended on
  "ran out of steps"; in the first run one reply came back in Czech to an English message.
  `node scripts/verify.mjs`: all steps passed in 61 s, 1,571 tests, 0 failed.
- 2026-12-03. Merged into main with `company-map` and `flow-closing` (`9146717`); verify passed on main. Every step
  is done, so this plan moves to `archive/`.
- 2026-12-05. The finding reported to the owner in the FH-1/FH-2 review (a confirmed call whose tool name a learned
  alias fixed when it was staged reached the `expect` in `tools.rs`) is fixed on main, on the owner's "Yes, port it".
  The fix was on `claude/cool-thompson-26d22a` (`42cfff0`, 2 Dec, never merged); merged via branch
  `port-alias-confirm`. `run.rs` conflicted with main's later changes and was resolved by hand: main's file, plus the
  fix's alias and normalize repairs on the staged proposal at "yes". The fix's new tests now build `Incoming` with
  `Incoming::text` (main added the `answer` field). The aliased-confirm test fails with the `run.rs` repair taken out.
  `node scripts/verify.mjs`: all steps passed in 81 s.
