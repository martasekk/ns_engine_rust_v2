# Chat elements: buttons, choice lists, forms and cards in the conversation (3 Dec 2026)

State: **draft 3 Dec, not approved**. Nothing built. Step ids `CE-<n>`, decisions `C-D<n>`. Rules: `CLAUDE.md`,
`docs/rust-guardrails.md`.
Related: `archive/2026-12-02-flow-closing.md` (the nudge fix: the paused-flow offer is decided in code, as a
yes-or-no question), `2026-11-26-classifier-router.md` (D3: a pending confirmation asks Jev nothing),
`2026-12-02-flow-switching.md` (sets of flows; production builds none yet, D4), `2026-11-26-public-datastore.md`
(`search_products`, `get_product`), `2026-12-03-one-app-ui.md` (on branch `one-app-ui`: the editor and its test chat
move to `app/src/admin/ui/flows.js`), `docs/flows-spec.md` (the flow file format).

## What the owner asked (3 Dec 2026)

"would there be option to support custom forms, and other things like that in chat? some cards etc, some elements in
the chat, buttons etc".

## Today (read 3 Dec, `main` at `312ae8a`)

Every way in and out carries plain text.

- **The port.** `Channel::recv() -> Incoming` and `Channel::send(&SessionId, &str)` (`crates/core/src/traits.rs:328`).
  `Incoming { session, text }` (`crates/core/src/action.rs:328`). About 35 types implement `Channel` (most are test
  doubles), and `Incoming { .. }` is written as a struct literal 139 times in 26 files.
- **The turn.** `Engine::run_turn(Incoming) -> Result<String, _>` has 126 callers. It appends `UserSaid { text }`
  first and `Replied { text }` last (`crates/engine/src/turn/run.rs:38`, `:831`); `dispatch.rs:662` sends the text.
  The other send is `Said` (`run.rs:419`), a line said mid-turn.
- **Replay** rebuilds a session's inputs from `UserSaid { text }` alone (`replay.rs`, `doubles_from`) and compares
  the normalized behavioural events.
- **Offers made in code already exist, as text:**
  - the paused-flow offer (`pause_nudge`, `run.rs:1079`): on the turn a flow is paused, and on the turn it gets its
    last detail, the model is told to end with "one short yes-or-no question";
  - the irreversible-action confirmation (`engine.confirm_irreversible`, default on): a guard's
    `NeedsConfirmation` settles the turn on a `Verbatim` text ("… Confirm to proceed.\nPlanned: …",
    `turn/tools.rs:77-95`) and appends `PendingConfirmation`. On the next turn only, `confirm_pending` is legal and
    the model must propose it; Jev is not asked (`decide_flow`, `KeptWaiting`);
  - a flow's missing details: the note "Flow X: still needed: role (key slot), … Ask the user for one at a time"
    (`FlowDef::note`, `crates/core/src/flow.rs:756`). A flow's roles are names mapped to fact keys; nothing says what
    kind of value a role takes.
- **The hub** (`crates/channel-hub`): every reply goes to every window on the session through sinks that are
  `mpsc::Sender<String>` ("a bounded queue of reply text and nothing else", `outbound.rs`). `attach` has 7 callers
  (`channel-http` chat, messages, hooks; `channel-tcp`; `engine` dispatch tests; `app/src/registry`).
- **Web chat** (`GET /chat`, `chat.rs`): `{"text":…}` in, `{"session":…,"text":…}` out (`wire.rs`), the same wire
  as the socket. `examples/web-chat.html` shows each reply with `textContent`. `POST /v1/messages` answers in the
  response body. Under a verified token, the web session is `<tenant>/web/<sub>` whichever of these carried it, so a
  session's id does not say what can draw it.
- **WhatsApp** (`whatsapp.rs`): sends `type: text` only (`:189-207`); `accept` skips every message without `text`
  (`:148-153`), so a button press would be dropped today.
- **The flow editor's test chat** (`app/src/admin/try_chat.rs`, `turn` at `:523`): calls `run_turn` directly and
  returns `reply` with the turn's decisions and steps; the page renders it. On `one-app-ui` the page code is
  `ui/flows.js` (`flows.html` is deleted there).
- **Catalogue tools** (`crates/datastore/src/tools.rs`): `search_products` and `get_product` return
  `ToolOutput { summary, artifact, trust }`: prose for the model, no structured product. The datastore's own doc
  treats catalogue text as untrusted.

## What WhatsApp allows (Meta's docs, read 3 Dec)

Confirmed on Meta's pages:
- **Reply buttons** (`interactive.type: button`): at most **3**; title at most **20** characters and unique in the
  message; id at most **256**; body at most **1024**; footer at most 60; optional header (text, image, video,
  document).
- **List** (`interactive.type: list`): at most 10 sections and **10 rows in all**; row title **24**, row
  description 72 (optional), row id **200**; the one list button's label **20**; body **4096**; text header 60;
  footer 60.
- **What a press delivers:** a message of `type: interactive`, with `interactive.button_reply { id, title }` or
  `interactive.list_reply { id, title, description }`, and `context.id`, the id of the message whose button was
  tapped.
- **Flows** (WhatsApp's own forms): sending one needs a verified business and "high message quality"; a flow is made
  in Meta's Flows Builder or API and published, then sent as `interactive.type: flow` with `flow_id` or
  `flow_name`, `flow_message_version: 3`, a `flow_token` of ours, and `flow_cta` (advised 30 characters or less).
  Completion arrives as `interactive.type: nfm_reply` with `response_json` as a JSON string; it does not name the
  flow, so the `flow_token` must. Outside the 24-hour window a flow goes only inside an approved template.
- **The 24-hour window:** buttons and lists are service messages, allowed inside the window without approval;
  outside it only approved templates.
- `cta_url` (a link button: label at most 20) and media-card carousel templates (2 to 10 cards, card body 160, up to
  2 buttons each) exist; product messages need a catalogue connected in Meta Commerce.

Not confirmed (marked so wherever used): whether a flow without an endpoint needs no encryption setup, the flow JSON
schema and publishing steps, whether a plain (non-template) flow message is allowed inside the window, the product
message limits, and whether `list_reply.description` is present when empty.

## Design

### The types (crate `nscore`, new module `crates/core/src/chat.rs`)

- **A reply is text plus elements.** `Reply { text: String, elements: Vec<Element> }`. `text` is always a whole
  message on its own: a channel that draws nothing else still says everything that matters.
  `Reply::fallback_text()` appends each element as numbered lines ("1. Continue / 2. Not now", or "Please send: Order
  number, Email") for channels that draw nothing; it is the one place that wording lives.
- **An element** is `Element { id: ElementId, purpose: Purpose, shape: Shape }`:
  - `ElementId(String)`, a newtype, `"<turn>-<n>"`: unique in the session, and an answer names it;
  - `Shape::Choices { options: Vec<Choice> }`, `Choice { id, label }`: one pick. The channel decides how to draw it
    (buttons up to 3, a list up to 10, numbered text beyond), so "buttons" and "a choice list" are one shape;
  - `Shape::Form { fields: Vec<Field> }`, `Field { role, label, input: Input }`;
  - `Shape::Cards { .. }`: later (CE-6), not defined until then;
  - `Purpose`, what an answer to it means, decided by the engine and never sent on a wire: `Confirm { pending:
    EventId }`, `Resume { flow }`, `Detail { flow, role }` (one choice-type detail), `Details { flow }` (a form).
- **An input type** for a flow's detail: `Input::{Text, Email, Date, Number, Choice { options }}`, with a pure
  `Input::check(&self, raw) -> Result<String, BadValue>` (trimmed, length-capped; email has one `@` and a dot in the
  domain; date is `YYYY-MM-DD`, what a browser's date field sends; number is digits with an optional decimal part;
  a choice is one of its option ids). A business rule on a domain type, as the guardrails ask.
- **Incoming** gains `answer: Option<Answer>`, with `Answer { element: ElementId, given: Given }` and
  `Given::{Choice(String), Form(BTreeMap<String, String>)}`, and a constructor `Incoming::text(session, text)` so
  the 139 literals change once, to a call. `text` stays: a channel always sends something readable (the label it
  showed), used only when the answer cannot be.
- **The flow file** gains `inputs: BTreeMap<role, DetailInput>`, `DetailInput { label, input }`, with
  `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]` like `description`, so every existing flow file
  round-trips unchanged. `FlowDef::validate` adds: an input names a declared role; a choice has 1 to 10 options with
  unique ids; and warnings (not errors) where WhatsApp would fall back to numbered text: more than 10 options, a label
  over 20 characters (3 or fewer options) or 24 (4 to 10).

### The port

- `Channel` gains one method with a default, so no existing implementor changes:
  `async fn send_reply(&self, session: &SessionId, reply: &Reply) -> Result<(), ChannelError>`, defaulting to
  `self.send(session, &reply.fallback_text())`. Only channels that draw elements override it (the hub's
  `TenantChannel`).
- `Engine::run_turn_full(Incoming) -> Result<Reply, EngineError>`; `run_turn` stays, returning `reply.text`, so its
  126 callers do not change. `dispatch.rs` calls the new one and `send_reply`. `Said` stays text.
- **The hub** carries `Arc<Reply>` in its sinks instead of `String`; `deliver` takes a `Reply`. Each ingress turns it
  into its own wire.

### Who decides the elements: the engine, in code

The model does not attach elements. Four sources, each a rule over the log and the flow (all in `engine`, from one
function called just before `Replied`):

1. **A confirmation** (the turn settled on a `PendingConfirmation`): `Choices` "Confirm" / "Cancel",
   `Purpose::Confirm`.
2. **The paused-flow offer** (the turn on which `pause_nudge` returned a line): "Continue" / "Not now",
   `Purpose::Resume`. The nudge's yes-or-no question stays in the text, so the text and the buttons agree, and a typed
   "yes" still works as today.
3. **A flow's missing details**, for the flow on after the turn:
   - only roles that have an `inputs` entry get a field (C-D5). A role with none is asked for in conversation, as
     today;
   - one missing role with a `Choice` input: `Choices` with `Purpose::Detail`; two or more fields: a `Form` with
     `Purpose::Details`;
   - shown on the turn the flow starts waiting, and again whenever the set of missing roles changes; not repeated on
     a turn where it did not change (C-D8), and not on a confirmation turn.
4. **Product cards** from catalogue results: later (CE-6, C-D7).

The elements a reply carries are recorded as `EventKind::Offered { elements }`, appended just before `Replied` when
there are any. Replay compares it like any behavioural event.

**The model gets no tool to offer choices** (C-D3). The flow-closing live check showed the model offering on every
turn when "once" was left to it; an element's answer is acted on in code (a fill, a resume, a confirm), which is
safe only when code made the offer; a tool whose presence varies changes the `tools` array under the provider's
prefix cache; and its arguments would need WhatsApp's 3-button and 20-character limits enforced anyway. A flow's
`Choice` inputs cover the case that matters (a detail with a fixed set of values). Revisit after CE-5 if the live
checks show replies that clearly wanted a choice.

### Answers

- **Validated against the log, never trusted.** An answer counts only if its `element` is in the `Offered` of the
  turn just before this one (elements expire with the next turn, like a confirmation), its choice id is one of that
  element's options, and its form keys are that form's roles. A stale or unknown answer is read as plain text (the
  channel's `text`); a forged one is the same. The session is the resolver's, so an answer cannot reach another
  session's offer.
- **Recorded.** `UserSaid { text }` keeps its 105 match sites unchanged and holds the readable form the engine
  composed from its own recorded labels, not the client's: "Continue", or "Order number: ZR-1001, Email:
  jana@example.com". So the history, Jev's `turns_before` and the model all read it as text. Right after it,
  `EventKind::Answered { answer }` records the answer as given. `doubles_from` pairs the two and replays an
  `Incoming` with the answer, so a replay takes the same path.
- **Typed numbers.** A message that is only a number ("1", "2.") while the previous turn offered exactly one
  `Choices` element is read as that option, the same way, and recorded as an `Answered` with `typed: true`. This is
  how the terminal, the socket and an over-long WhatsApp list are answered. Any other text is just text.
- **What each answer does:**
  - **Confirm** (pending still live): no emitter call for the first iteration; the engine takes the `confirm_pending`
    path itself (appends `Confirmed`, runs the staged proposal through the guards as today), then the loop carries
    on to write the reply. How replay tells this engine-made step from a model's proposal is CE-2's first design
    item; the check is a replayed session with a Confirm press.
  - **Cancel:** `confirm_pending` is not legal this turn, so a "Cancel" press can never confirm; the text "Cancel"
    goes to the model, which answers. The pending expires as today.
  - **Continue:** the paused flow is put on in code, without asking Jev (C-D2), recorded `FlowDecided { on:
    paused flow, why: Answered }`; `fold` already clears the pause when the paused flow is put on.
  - **Not now:** what is on stays, `why: Answered`, no Jev call. The pause runs out as today; the nudge does not come
    again (once is already enforced).
  - **A detail choice or a form:** Jev is not asked (a form carries no topic, like a "yes" to a confirmation:
    classifier-router D3); the flow that offered it stays on, `why: Answered`. Each valid value is written as an
    engine-made `remember_fact` call (`ToolCalled` + `ToolReturned`, as `Deep` recall is recorded), under the slot
    its role maps to, **before** `flow_view` and `paused_needs` run, so the tool a full form unlocks is offered on
    the first iteration. Only the offered form's roles can be written (the precedent: the test chat refuses
    `admin.password`). Values carry the trust of anything the customer typed. An invalid value is not stored, and the
    flow note gains one line: "<label> was not valid (<reason>); ask for it again."
- **`FlowWhy::Answered`** (serialized `answered`): "the customer answered an element the engine offered; nothing was
  asked". The editor labels it "answered: <label>".

### Channels and fallbacks

| Channel | Choices | Form | Answers in |
|---|---|---|---|
| Web chat (`/chat`), `POST /v1/messages` | buttons (any count; a list look past 3) | an HTML form, typed fields | `{"text", "answer"}` |
| Flow editor's test chat | as the web chat | as the web chat | the same, through `/api/try/turn` |
| WhatsApp | ≤3 options with labels ≤20: reply buttons; ≤10 with labels ≤24: a list; else numbered text | not drawn (C-D6): the model asks one at a time, as today, and a choice-type detail still gets its buttons or list | `button_reply` / `list_reply` → `Answer` |
| Socket (`channel-tcp`), terminal (`channel-cli`) | numbered text (`fallback_text`) | "Please send: …" line | typed numbers |

- **Wire** (channel-http and channel-tcp, shared shape): out gains `"elements": [...]`, left out when empty, so every
  existing client and wire test reads the same bytes. An element on the wire: `{"id", "kind": "choices" | "form",
  "options": [{"id", "label"}], "fields": [{"name", "label", "input", "options"?}]}`. `purpose` never leaves the
  engine. In: `{"text": …, "answer": {"element", "choice"} | {"element", "values"}}`.
- **Who draws what.** The engine offers the same elements whatever the ingress (it cannot know: one web session may
  have a browser window and a socket client at once, and the reply goes to both), and each ingress draws what it can
  and falls back to `fallback_text` for the rest. A form on a channel that cannot draw it is dropped, since the reply
  text asks for the details anyway. A declared capability per message (C-D9) is only needed if the live checks show
  the text and the elements reading badly together.
- **Web pages draw every label and field with `textContent`/`value`, never `innerHTML`**: labels come from flow files
  and, with cards, from the catalogue. After a newer reply, older elements are disabled in the page (the server
  refuses them anyway).
- **WhatsApp ids:** a button or row id is `<element id>/<choice id>` (well under 200 characters), so a press maps back
  without state. `accept` turns `interactive.button_reply` / `list_reply` into an `Arrival` carrying the answer and
  its `title` as text; `nfm_reply` and other types are still skipped. `Platform` (a public trait in channel-http)
  gains `reply_with(&self, transport, to, reply: &Reply)` defaulting to `reply(…, &reply.fallback_text())`.

### Labels

"Continue", "Not now", "Confirm", "Cancel" are the engine's own words and the first shop is Czech. They come from
the company config (C-D4): `[chat.labels] continue, not_now, confirm, cancel`, English by default. A detail's label
and its options' labels are the company's own, written in the flow editor.

### The flow editor and the test chat (coordinated with `one-app-ui`)

- **Per-detail input types** are edited in the editor's roles section: each role gets a label and an input type, and
  a `Choice` its options (id and label), with the WhatsApp warnings shown at save. On `main` that is
  `app/src/admin/flows.html` (`buildRolesForm`); on `one-app-ui` it is `app/src/admin/ui/flows.js`. This plan does
  not edit either until `one-app-ui` is merged into main: CE-4 starts after that merge, and asks first if it has
  not happened.
- **The test chat** returns the reply's `elements` beside `reply`, draws them as the web chat does, posts presses and
  form values as `answer`, and its step list shows `answered` and `offered` lines.
- **Before the editor exists** (CE-2, CE-3), the sample flows in `app/src/admin/sample_flows/` get `inputs` written by
  hand (`returns`: order number as text, email as email, reason as a choice), so the elements can be seen in the
  test chat as soon as CE-4's page part lands.

## Decisions (owner)

| # | Question | Proposed |
|---|---|---|
| C-D1 | The core types and the port change | **Approve the "New public items" below.** Additive: no existing `Channel` impl or `run_turn` caller changes; old logs and flow files read as before |
| C-D2 | A "Continue" press | **Resume in code, no Jev call** (the press means one thing; the offer was made in code, so the answer is taken in code). Option (b): send the label to Jev as text, as a typed "yes" is today; then CE-0 measures Jev on the exact labels first ("Not now" must never resume) |
| C-D3 | A tool for the model to offer choices | **No**, for the reasons in Design. Revisit after CE-5 |
| C-D4 | The engine's four labels | **Company config `[chat.labels]`**, English defaults; shown in the Bot tab once `one-app-ui` is merged. Option (b): English only for now |
| C-D5 | Which details get a form field | **Only roles with an input defined** (opt-in per detail). Option (b): every required role as a text field by default, labelled from its role name |
| C-D6 | Forms on WhatsApp | **Today's one-question-at-a-time**, with a choice-type detail as buttons or a list. WhatsApp Flows need a verified business and a flow published at Meta per form (so per flow version): not in this plan |
| C-D7 | Product cards | **Later (CE-6), with its own approval**: the catalogue tools return prose only, so cards need structured tool output, a public type change |
| C-D8 | How often a form is shown | **When the flow starts waiting, and when what it waits for changes**; not repeated otherwise |
| C-D9 | Channels declaring what they draw | **Not now**: the engine offers the same everywhere and each channel draws down. Add a recorded per-message capability only if the live checks need it |

## New public items (approval needed before code)

- `nscore::chat` (new module): `Reply`, `Element`, `ElementId`, `Shape` (`Choices`, `Form`), `Choice`, `Field`,
  `Input` (+ `check`), `BadValue`, `Purpose`, `Answer`, `Given`. Serde-derived (they are stored in events).
- `Incoming::answer: Option<Answer>` and `Incoming::text(session, text)`.
- `Channel::send_reply` (default method).
- `EventKind::Answered { answer }` and `EventKind::Offered { elements }`. Old logs have neither.
- `FlowWhy::Answered`, serialized `answered`.
- `FlowDef::inputs` and `nscore::flow::DetailInput`.
- `Engine::run_turn_full`.
- `channel-hub`: sinks and `deliver` carry `Arc<Reply>`; `attach` returns a receiver of them.
- `channel-http`: `Platform::reply_with` (default method); the wire fields `elements` (out) and `answer` (in).
- Config: `[chat.labels]` (C-D4).
- No new dependency and no new crate.

## Existing tests this changes (approval needed)

- **Mechanical, no assertion changes:** the 139 `Incoming { session, text }` literals in 26 files (tests in
  `engine/tests/*`, `channel-http/tests/wire.rs`, `channel-tcp/tests/wire.rs`, `app/tests/*`, and in-crate tests)
  become `Incoming::text(..)`; the `attach` callers' tests read `reply.text` where they read the `String`.
- **Unchanged by design:** every wire test (`elements` is left out when empty); `run_turn`'s callers; the
  `a_reply_is_a_graph_call_with_the_companys_own_token` body (a reply with no elements is still `type: text`);
  `a_status_callback_is_accepted_and_carries_no_message` (statuses still carry no turn). Its doc line "non-text
  messages carry no turn" changes to "non-text messages other than a button or list reply".
- **Engine:** no existing assertion changes. The confirmation tests (`turn_loop.rs`) and the pause tests
  (`flow_pause.rs`) send no answers, so they take today's path. The pause and confirmation turns now also append an
  `Offered` event: any test that compares a whole normalized log or counts events on those turns changes its
  expected list. CE-2 lists each one it finds and stops for approval before changing it.
- If a step finds any other test affected, it stops and asks.

## Steps

The smallest useful slice is CE-1 to CE-4: Confirm/Cancel and Continue/Not now buttons, and a form for a flow's
missing details, in the web chat and the test chat. Each step ends with `node scripts/verify.mjs`.

### CE-0. Measure Jev on the labels (only if C-D2 (b))
Files: none committed. FC-1's script, rerun on the nudge's question followed by each label in English and Czech,
the pause live: "Continue" must resume (at least 9 of 10), "Not now" must not (0 of 10). About $0.01. If a bar is
missed, stop and report.

### CE-1. The types and the port (core, engine plumbing, no behaviour)
Files: `crates/core/src/chat.rs` (new), `action.rs`, `traits.rs`, `event.rs`, `flow.rs`, `lib.rs`;
`crates/engine/src/replay.rs`, `dispatch.rs`, `turn/run.rs` (`run_turn_full`, always no elements); the 26 files with
`Incoming` literals; `docs/flows-spec.md` (the `inputs` field).
- Tests: serde round trips of every new type; an old log (no `Answered`/`Offered`) folds and replays as before; a v1
  flow file and every sample flow round-trip byte-for-byte; `Input::check` for each type (valid, invalid, edge
  lengths); `validate` errors and WhatsApp warnings for `inputs`; `fallback_text` for choices and forms;
  `send_reply`'s default sends `fallback_text`; `run_turn` and `run_turn_full` give the same text.

### CE-2. Elements and answers (engine)
Files: `crates/engine/src/turn/run.rs`, `turn/tools.rs`, `turn/legal.rs`, `state.rs`, `replay.rs`, a new
`crates/engine/tests/chat_elements.rs`; `crates/core/src/flow.rs` (`FlowWhy::Answered`); the sample flows' `inputs`
and the `[chat.labels]` config read (`app/src/config.rs`, `factory.rs`, passed to the engine through
`EngineConfig`).
- First, the replay design for an engine-made confirm (see Answers), written into this plan's Log.
- Tests:
  - a staged action's reply offers Confirm/Cancel; Confirm runs it with no emitter proposal for it; Cancel cannot
    confirm even if the model proposes `confirm_pending`; a Confirm one turn late is plain text;
  - the pause turn offers Continue/Not now; Continue resumes with no classifier call (a classifier double that
    fails if called) and clears the pause; Not now keeps rest, no call, and no second offer;
  - a flow waiting for two roles with inputs offers a form, not repeated on the next turn if nothing changed, shown
    again with one field after one is given in text; a role without an input gets no field;
  - a full valid form fills both facts with no model extraction and the unlocked tool is offered on the first
    iteration; an invalid email is not stored and the note says so; a form naming another role, or `admin.password`,
    writes nothing;
  - a typed "2" after a Choices offer is that option; "2 kusy" is text; "2" with no offer is text;
  - a stale or unknown element id is text;
  - a replayed session with a form, a Continue and a Confirm press replays with no divergence.

### CE-3. Web chat and the HTTP routes (channel-hub, channel-http, channel-tcp)
Files: `crates/channel-hub/src/outbound.rs`, `tenant.rs`; `crates/channel-http/src/wire.rs`, `chat.rs`,
`messages.rs`, `hooks.rs` (carries `Reply`, still text to the platform until CE-5); `crates/channel-tcp` (the shared
wire; draws `fallback_text`); `examples/web-chat.html` (buttons, list look past 3, a form with typed inputs, disabled
once a newer reply arrives, `textContent` only); `app/src/registry` (the `attach` caller).
- Tests: wire round trips with and without `elements`/`answer` (old frames unchanged); a reply with elements reaches
  two windows on one session; a socket client receives the numbered text; an `answer` frame reaches the engine as an
  `Incoming` with the answer; a malformed `answer` is ignored like a malformed frame. The page checked in a browser
  (headless Chrome, as one-app-ui's passes), against the sample flows.

### CE-4. The test chat and the flow editor (app), after `one-app-ui` is merged
Files: `app/src/admin/try_chat.rs` (`run_turn_full`, `elements` in the response, `answer` in the request, `answered`
and `offered` steps); `app/src/admin/ui/flows.js` and `app.css` (the test chat's drawing; the roles section's input
editor with the WhatsApp warnings); the `[chat.labels]` fields in the Bot tab (`schema.rs`).
- Tests: `/api/try/turn` returns `elements` for a waiting flow with inputs and accepts an `answer`; a flow saved with
  `inputs` round-trips through the editor's save; an invalid `inputs` entry is refused with the validator's message.
- **Live check** on `openai/gpt-5.6-luna`, company set with `triage` at rest: `returns` with the form (fill it, one
  invalid email, then a fix); a side question, then Continue; a second conversation with Not now; `forget_all` with
  Confirm and with Cancel. Watch whether the model's text and the form read well together (C-D9). Logged here with
  screenshots.

### CE-5. WhatsApp buttons and lists (channel-http)
Files: `crates/channel-http/src/whatsapp.rs`, `platform.rs`, `hooks.rs`.
- `reply_with`: choices as reply buttons or a list within Meta's limits (body cut to 1024 for buttons), else
  `fallback_text`; a form is not drawn. `accept`: `button_reply`/`list_reply` → an `Arrival` with the answer.
- Tests: the Graph bodies for 2, 3, 4 and 11 options and for a 21-character label (mock transport); a
  `button_reply` and a `list_reply` delivery become answers; an `nfm_reply` and an image are still skipped; the id
  round trip `<element>/<choice>`.
- Live check on the Meta test number, if the owner sets one up; otherwise the mock tests only, said so in the Log.

### CE-6. Product cards (later, own approval)
A design addendum to this plan first: structured product output from `search_products`/`get_product` (a public
change to `ToolOutput` or a sibling), which products a reply shows (those the reply names, at most 3 or 10), the card
fields (name, price, stock, image, link), drawing with `textContent` and an image only from the shop's own domain, and
WhatsApp's fallback (`cta_url` per product, or text). Not before DS-8's real-index run.

## Not in this plan

- WhatsApp Flows (C-D6), templates and carousel templates (outside the 24-hour window), product messages from a Meta
  catalogue.
- A model tool for choices (C-D3).
- Proactive messages with elements (`send` without a turn).
- Rich text or markdown in replies, images in replies other than cards, file uploads, location.
- A recorded per-message capability (C-D9), unless the live checks call for it.

## Risks

- **The port change's ripple.** 139 literals, 7 `attach` callers, the hub's sink type. Additive defaults keep the
  impls and `run_turn` callers unchanged; the rest is one mechanical commit in CE-1, checked by verify.
- **Replay of an engine-made confirm.** `doubles_from` scripts the model from recorded `Proposed` events; a confirm
  taken in code must not be read back as the model's. Designed first in CE-2, proven by a replay test.
- **The text and the form disagree.** The model, told to ask one at a time, asks for one detail while the form shows
  three. Harmless but odd; CE-4's live check decides whether the note changes on form turns, which would need C-D9.
- **Forms on channels that cannot draw them** are dropped silently; the reply text asks anyway. A socket client sees
  "Please send: …" after the model's own question.
- **A typed number misread.** "2" after an offer is taken as option 2; a customer answering "how many?" with "2" in
  the same turn as an offer would be misread. Only a message that is nothing but the number, only right after a
  single Choices offer.
- **Untrusted labels.** Flow labels are the company's; catalogue text (cards) is not trusted at all. Pages draw with
  `textContent`; WhatsApp gets plain strings.
- **`one-app-ui`.** CE-4 edits `ui/flows.js` and `schema.rs`, which that branch owns until it merges. CE-4 waits.
- **Production sets.** Continue/Not now appear only with a set of two or more flows, which today means the test chat
  (flow-switching D4). Confirm/Cancel and forms work with one flow, in production too.
- **verify on this PC** fails today on cargo-deny's RUSTSEC advisories (one-app-ui's Log, 3 Dec), on main as well.
  Each step reports it rather than skipping it.

## Progress

- [ ] Fable review
- [ ] Owner's decisions C-D1 to C-D9 and the test changes
- [ ] CE-1 to CE-5 (CE-0 only under C-D2 (b); CE-6 later)

## Log

- 2026-12-03. Draft, from the owner's question. Code read on `main` at `312ae8a`, `one-app-ui` at `5af0751`
  (UI-3). Meta's limits read from its developer docs the same day (one research agent; numbers quoted from the
  pages, the unconfirmed ones marked). Nothing run.
