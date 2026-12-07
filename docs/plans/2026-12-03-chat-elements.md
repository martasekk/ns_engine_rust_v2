# Chat elements: buttons, choice lists, forms and cards in the conversation (3 Dec 2026)

State: **approved 3 Dec 2026 (C-D1 to C-D10 as proposed, the new public items and the test changes; owner: "yes" to "Approve the chat-elements plan as recommended?")**. CE-1 to CE-4 built 4 Dec on `claude/competent-keller-3fbade` (main merged in 4 Dec; verify all green). One Fable review (approve with changes: all nine required changes
and most suggestions are in this text, see Log). Step ids `CE-<n>`, decisions `C-D<n>`. Rules:
`CLAUDE.md`, `docs/rust-guardrails.md`.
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
  `Incoming { session, text }` (`crates/core/src/action.rs:328`). About 35 types implement `Channel`, most of them
  test doubles. Two wrap another channel and forward `send`: `CountedChannel`, around every company's hub channel
  under `serve` (`app/src/registry/mod.rs:152-161`, `stats.rs:70-93`), and `WithDesktop`
  (`crates/components-std/src/desktop_channel.rs:130`). `Incoming { .. }` is written as a struct literal 138 times
  in 26 files.
- **The turn.** `Engine::run_turn(Incoming) -> Result<String, _>` has 125 callers. It appends `UserSaid { text }`
  first and `Replied { text }` last (`crates/engine/src/turn/run.rs:38`, `:831`); `dispatch.rs:662` sends the text.
  The other send is `Said` (`run.rs:419`), a line said mid-turn.
- **The router** is on by default (`app/src/config.rs:510-519`): a message with no cue is a `Chat` turn, which is
  offered no registered tool (`router.rs:298-302`, `turn/legal.rs:74`). A pending confirmation routes `Task` whatever
  its words (`router.rs:253-260`).
- **Grounding.** A `remember_fact` value is grounded only as an exact substring of a `UserSaid`
  (`crates/provenance/src/classify.rs:28-61`); anything else is `Residual`, stored at confidence 0.5 as unverified,
  or refused under `remember_residual = never` (`turn/builtins.rs:320-345`).
- **Replay** rebuilds a session's inputs from `UserSaid { text }` alone (`replay.rs`, `doubles_from`; `Doubles` at
  `:200`), scripts the model from the recorded `Proposed` events, and compares the normalized behavioural events.
  `ReplayOptions` (`:108-123`) carries a flow set but no single flow; the evolution pass replays with `flows: None`
  (`crates/evolution/src/symbolic.rs:199-209`) and reads `Doubles.user_inputs` (`notes.rs:281-301`). Production runs
  one `flow` and no set (`app/src/factory.rs:652-656`), so its logs carry no `FlowDecided`.
- **Logs and old binaries.** `EventKind` has no catch-all variant (`crates/core/src/event.rs:13-15`) and `load` fails
  on an unknown `type` (`crates/memory-sqlite/src/lib.rs:1222`): a binary older than a new event kind cannot open a
  session that holds one.
- **Offers made in code already exist, as text:**
  - the paused-flow offer (`pause_nudge`, `run.rs:1079`): on the turn a flow is paused, and on the turn it gets its
    last detail, the model is told to end with "one short yes-or-no question";
  - the irreversible-action confirmation (`engine.confirm_irreversible`, default on): a guard's
    `NeedsConfirmation` settles the turn on a `Verbatim` text ("… Confirm to proceed.\nPlanned: …",
    `turn/tools.rs:77-95`) and appends `PendingConfirmation`. On the next turn only, `confirm_pending` is legal and
    the model must propose it (`run.rs:584-611`); Jev is not asked (`decide_flow`, `KeptWaiting`);
  - a flow's missing details: the note "Flow X: still needed: role (key slot), … Ask the user for one at a time"
    (`FlowDef::note`, `crates/core/src/flow.rs:756`). A flow's roles are names mapped to fact keys; nothing says what
    kind of value a role takes. `role_is` edges compare a stored value with fixed values (`flow.rs:582-586`).
- **The hub** (`crates/channel-hub`): every reply goes to every window on the session through sinks that are
  `mpsc::Sender<String>` ("a bounded queue of reply text and nothing else", `outbound.rs`). `attach` is called by
  `channel-http`'s chat, messages and hooks, `channel-tcp`'s listener, and three hub tests.
- **Web chat** (`GET /chat`, `chat.rs`): `{"text":…}` in, `{"session":…,"text":…}` out (`wire.rs`), the same wire
  as the socket. `examples/web-chat.html` shows each reply with `textContent`. `POST /v1/messages` answers in the
  response body. Under a verified token the web session is `<tenant>/web/<sub>` whichever of these carried it, so a
  session's id does not say what can draw it.
- **WhatsApp** (`whatsapp.rs`): sends `type: text` only (`:189-207`); `accept` skips every message without `text`
  (`:148-153`), so a button press would be dropped today. `Arrival` (`platform.rs:30-51`) carries text only.
- **The flow editor's test chat** (`app/src/admin/try_chat.rs`, `turn` at `:523`): calls `run_turn` directly and
  returns `reply` with the turn's decisions and steps. On `one-app-ui` the page code is `ui/flows.js`
  (`flows.html` is deleted there).
- **Catalogue tools** (`crates/datastore/src/tools.rs`): `search_products` and `get_product` return
  `ToolOutput { summary, artifact, trust }`: prose for the model, no structured product. The datastore's own doc
  treats catalogue text as untrusted.

## What WhatsApp allows (Meta's docs, read 3 Dec)

Confirmed on Meta's pages:
- **Reply buttons** (`interactive.type: button`): at most **3**; title at most **20** characters and unique in the
  message; id at most **256**; body at most **1024**; footer at most 60; optional header (text, image, video,
  document).
- **List** (`interactive.type: list`): at most 10 sections and **10 rows in all**; row title **24**, row
  description 72 (optional), row id **200**; the list's one button label **20** (required); body **4096**; text
  header 60; footer 60.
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
  `Reply::fallback_text(&self, labels: &Labels)` appends each element as numbered lines ("1. Continue / 2. Not
  now", or "<please_send>: Order number, Email") for channels that draw nothing; it is the one place that wording
  lives, and its words come from the company's labels, not from `nscore`.
- **An element** is what a channel may see: `Element { id: ElementId, shape: Shape }`:
  - `ElementId(String)`, a newtype, `"<turn>-<n>"`: unique in the session, and an answer names it;
  - `Shape::Choices { options: Vec<Choice> }`, `Choice { id, label }`: one pick. The channel decides how to draw it
    (buttons up to 3, a list up to 10, numbered text beyond), so "buttons" and "a choice list" are one shape. A
    choice id matches `[A-Za-z0-9_.-]{1,64}`;
  - `Shape::Form { fields: Vec<Field> }`, `Field { role, label, input: Input }`;
  - `Shape::Cards { .. }`: later (CE-6), not defined until then.
- **What an offer means** is kept beside the element, never in it, so it cannot reach a wire by mistake:
  `Offer { element: Element, purpose: Purpose }`, with `Purpose::{Confirm { pending: EventId }, Resume { flow },
  Details { flow }}`. A single choice-type detail is a `Details` offer whose element is `Choices`.
- **An input type** for a flow's detail: `Input::{Text, Email, Date, Number, Choice { options }}`, with a pure
  `Input::check(&self, raw) -> Result<String, BadValue>`: trimmed, at most 500 characters (an email 254); an email
  has one `@` and a dot in the domain; a date is `YYYY-MM-DD`, what a browser's date field sends; a number is digits
  with an optional decimal part; a choice is one of its option ids. A business rule on a domain type, as the
  guardrails ask.
- **Labels** (`nscore::chat::Labels`): the engine's own words, `continue`, `not_now`, `confirm`, `cancel`,
  `choose` (the WhatsApp list button) and `please_send`, from company config (C-D4), each at most 20 characters
  (checked at load).
- **Incoming** gains `answer: Option<Answer>`, with `Answer { element: ElementId, given: Given }` and
  `Given::{Choice(String), Form(BTreeMap<String, String>)}`, and a constructor `Incoming::text(session, text)` so
  the 138 literals change once, to a call. `text` stays: a channel always sends something readable (the label it
  showed), used only when the answer cannot be.
- **The flow file** gains `inputs: BTreeMap<role, DetailInput>`, `DetailInput { label, input }`, with
  `#[serde(default, skip_serializing_if = "BTreeMap::is_empty")]` like `description`, so every existing flow file
  round-trips unchanged. `FlowDef::validate` gains errors (new `FlowError` variants): an input names an undeclared
  role; a choice has no options, more than 10, or duplicate or ill-formed ids. A new `FlowDef::warnings()` (the
  set-level `FlowSet::warnings` exists, `flow.rs:327`; a flow has none today) says where WhatsApp falls back to
  numbered text (a label over 20 characters with 3 options or fewer, over 24 with 4 to 10) and where a choice's ids
  do not cover a `role_is` edge's values on that role.

### The port

- `Channel` gains one method with a default: `async fn send_reply(&self, session: &SessionId, reply: &Reply,
  labels: &Labels) -> Result<(), ChannelError>`, defaulting to `self.send(session, &reply.fallback_text(labels))`.
  Channels that draw elements override it (the hub's `TenantChannel`), and **so do the two wrappers**,
  `CountedChannel` and `WithDesktop`, which delegate to the inner channel's `send_reply` (counting as `send` does).
  Without that, every company under `serve` would get the text fallback, and the hub tests would not notice; CE-3
  tests it through the registry.
- `Engine::run_turn_full(Incoming) -> Result<Reply, EngineError>`; `run_turn` stays, returning `reply.text`, so its
  125 callers do not change. `dispatch.rs` calls the new one and `send_reply`. `Said` stays text.
- **The hub** carries `Arc<Outgoing>` in its sinks instead of `String` (`Outgoing { reply, labels }`, owner 4 Dec, see
  Log); `deliver` takes one. Each ingress turns it into its own wire.

### A switch, because of old binaries

`[chat] elements = true|false` per company, **off by default** (C-D10). Off, the engine offers nothing and reads every
answer as text, so no `Offered` or `Answered` and no `FlowWhy::Answered` is ever written: the log stays readable by
today's binary. On, a session that has shown an element cannot be opened by a binary from before CE-2 (`load` fails
on the unknown kind), so a rollback past CE-2 means keeping those sessions closed or deploying a build that reads
them. The switch stays off in production until CE-4's live check passes, and the test chat turns it on for itself.

### Who decides the elements: the engine, in code

The model does not attach elements. Three sources now, one later; each a rule over the log and the flow, in one
engine function called just before `Replied`:

1. **A confirmation** (the turn settled on a `PendingConfirmation`): `Choices` confirm / cancel,
   `Purpose::Confirm`.
2. **The paused-flow offer** (the turn on which `pause_nudge` returned a line): continue / not now,
   `Purpose::Resume`. The nudge's yes-or-no question stays in the text, so the text and the buttons agree, and a typed
   "yes" still works as today.
3. **A flow's missing details**, for the flow on after the turn:
   - only roles that have an `inputs` entry get a field (C-D5). A role with none is asked for in conversation, as
     today;
   - one missing role with a `Choice` input: a `Choices` element; otherwise every missing role with an input as one
     `Form`;
   - **shown** on the turn the flow starts waiting, and again whenever the set of missing roles with inputs differs
     from the one in this flow's latest `Details` offer (a pure function of the log); not repeated on a turn where it
     did not change (C-D8);
   - **answerable** while it is this flow's latest `Details` offer and the flow still waits for one of its roles, so
     a side question in between ("where do I find my order number?") does not lose the form. Confirm and Resume
     stay strict: answerable on the next turn only.
4. **Product cards** from catalogue results: later (CE-6, C-D7).

**One element per reply.** Priority: Confirm, then Resume, then Details. A confirmation turn settles on its own text,
so nothing competes with it. A turn that offers a paused flow back while another waiting flow is on shows the
continue / not now pair only; the flow on's details are still asked for in the reply text, and its latest `Details`
offer stays answerable.

The offers a reply carries are recorded as `EventKind::Offered { offers: Vec<Offer> }`, appended just before
`Replied`. `normalize` prints it as `Offered <element id> <purpose> <shape kind> <option or field ids>`, labels
left out (they are configuration). `SessionState` gains `offers`: the live offers as of the end of the log (the last
turn's Confirm/Resume, each flow's latest Details), folded from `Offered` and cleared as their rules say.

**The model gets no tool to offer choices** (C-D3). The flow-closing live check showed the model offering on every
turn when "once" was left to it; an element's answer is acted on in code (a fill, a resume, a confirm), which is
safe only when code made the offer; a tool whose presence varies changes the `tools` array under the provider's
prefix cache; and its arguments would need WhatsApp's 3-button and 20-character limits enforced anyway. A flow's
`Choice` inputs cover the case that matters (a detail with a fixed set of values). Revisit after CE-5 if the live
checks show replies that clearly wanted a choice.

**The model's own fills of a choice detail** are checked too: when the model calls `remember_fact` into a slot whose
role has an input, the value goes through `Input::check` (a choice's label, typed by the customer, is mapped to its
id), and the flow note lists a choice role's options ("reason: one of damaged, wrong_item, other"). So a typed
"wrong size" and a pressed button store the same kind of value, and `role_is` edges keep firing.

### Answers

- **Validated against the log, never trusted.** An answer counts only if its `element` is one of
  `SessionState::offers`, its choice id is one of that element's options, and its form keys are that form's roles
  still missing. A stale, unknown or forged answer is read as plain text (the channel's `text`). The session is the
  resolver's, so an answer cannot reach another session's offer.
- **Recorded.** `UserSaid { text }` keeps its 105 match sites unchanged and holds the readable form the engine
  composed from its own offer, not the client's words: the option's label, or "Order number: ZR-1001, Email:
  jana@example.com" from the normalized values. So the history, Jev's `turns_before` and the model all read it as
  text, and every form value is a substring of it. Right after it, `EventKind::Answered { answer, typed:
  Option<String> }` records the answer as resolved; `normalize` prints `Answered <element> <choice or roles>`.
- **Typed numbers.** A message that is only a number ("1", "2.") while exactly one `Choices` element is live and its
  purpose is not `Confirm` is read as that option, recorded with `typed: Some(<the raw text>)`. This is how the
  terminal and an over-long WhatsApp list are answered. A bare "1" never confirms an irreversible action (a web user
  sees buttons without numbers); a typed "yes" already does that, through the model. Any other text is just text.
  So the confirm pair is never numbered on a text channel either (C-D11): `fallback_text` shows it as one line,
  "Confirm / Cancel", and `Shape::numbered` is the one rule both the fallback and the typed-number path read.
- **Replay.** `doubles_from` pairs each `Answered` with the `UserSaid` before it into `Doubles::answers`. A pressed
  answer is replayed as an `Incoming` with that answer; a typed one as the raw text with no answer, so the replay
  runs the typed path again. `ReplayOptions` gains the single `flow` and the `labels` the recording ran with, and
  the evolution pass passes the company's (`symbolic.rs:199`), or its replays diverge on `Offered` and every such
  session drops out of the learned-rules gate as `skipped_baseline`. `notes.rs:281-301` reads `user_inputs` and
  takes the same pairing.
- **Routing.** An accepted answer routes the turn `Task`, set in the turn before the router is asked (no change to
  the public `RouteInput`), as a pending confirmation does; otherwise a form's text, which carries no cue, is a
  `Chat` turn under the default router and the tool a full form unlocks is not offered.
- **What each answer does:**
  - **Confirm** (pending still live): the first iteration calls no emitter. The engine appends `Confirmed { pending
    }` after `Answered`, records no `Proposed`, and runs the staged proposal through the guards and the tool as
    `confirm_pending` does today (`run.rs:584-611`), with the turn's proposal id (`Ctx.pid`) set to the staged
    proposal's id. Then the loop carries on to write the reply. Replay needs nothing more: no `Proposed` is recorded,
    so the scripted model is not asked for one.
  - **Cancel:** `confirm_pending` is not legal this turn, so a cancel press can never confirm; the label goes to the
    model as text, which answers. The pending expires as today.
  - **Continue:** the paused flow is put on in code, without asking Jev (C-D2), recorded `FlowDecided { on: paused
    flow, why: Answered }`. If the flow on also waits, it is left the way Jev's return leaves it: recorded
    `Interrupted`, and it becomes the new pause (`flow.rs:501-508`). `fold` already clears the pause when the paused
    flow is put on.
  - **Not now:** what is on stays, `why: Answered`, no Jev call. The pause runs out as today; the nudge does not come
    again (once is already enforced).
  - **A detail choice or a form:** Jev is not asked (a form carries no topic, like a "yes" to a confirmation:
    classifier-router D3); the flow that offered it stays on, `why: Answered`. With a single flow (production) no
    `FlowDecided` is written at all, as today (`run.rs:852`). Each valid value is written **before** `flow_view` and
    `paused_needs` run, so the tool a full form unlocks is offered on the first iteration:
    - by the engine, not through the builtin, so the residual policy never sees it: `ToolCalled remember_fact` with
      classified args and `ToolReturned`, and no `Proposed`;
    - a typed value's provenance is `UserInput` (its span in the composed `UserSaid`), a choice's is `Transform {
      func: "choice", inputs: [UserInput span of its label] }`; trust `User`, confidence 1.0;
    - only the offer's own roles, through the role's slot (the precedent: the test chat refuses `admin.password`).
    An invalid value is not stored, and the flow note gains one line: "<label> was not valid (<reason>); ask for it
    again."
- **`FlowWhy::Answered`** (serialized `answered`): "the customer answered an element the engine offered; nothing was
  asked". The editor labels it "answered: <label>".

### Channels and fallbacks

| Channel | Choices | Form | Answers in |
|---|---|---|---|
| Web chat (`/chat`), `POST /v1/messages`, socket (`channel-tcp`) | the wire carries `elements`; the web page draws buttons (a list look past 3) | the web page draws an HTML form with typed fields | `{"text", "answer"}` |
| Flow editor's test chat | as the web chat | as the web chat | the same, through `/api/try/turn` |
| WhatsApp | ≤3 options, labels ≤20: reply buttons; ≤10, labels ≤24: a list; else numbered text | its first field if that is a choice, as buttons or a list; otherwise not drawn (C-D6), and the model asks one at a time, as today | `button_reply` / `list_reply` → `Answer` |
| Terminal (`channel-cli`) | numbered text (`fallback_text`); the confirm pair unnumbered, "Confirm / Cancel" (C-D11) | the "please send" line | typed numbers; for the confirm pair, a typed word the model reads |

- **Wire** (channel-http and channel-tcp, one shared shape): out gains `"elements": [...]`, left out when empty, so
  every existing client and wire test reads the same bytes. An element on the wire: `{"id", "kind": "choices" |
  "form", "options": [{"id", "label"}], "fields": [{"name", "label", "input", "options"?}]}`. `text` is the reply's
  own text; a socket client that ignores `elements` still has the question in it, and one that draws them has what
  it needs. In: `{"text": …, "answer": {"element", "choice"} | {"element", "values"}}`.
- **Who draws what.** The engine offers the same elements whatever the ingress (it cannot know: one web session may
  have a browser window and a socket client at once, and the reply goes to both), and each ingress draws what it can
  and falls back to text for the rest. A form on a channel that cannot draw it is dropped, since the reply text asks
  for the details anyway. A declared capability per message (C-D9) is only needed if the live checks show the text
  and the elements reading badly together.
- **Web pages draw every label and field with `textContent`/`value`, never `innerHTML`**: labels come from flow files
  and, with cards, from the catalogue. An element is shown disabled once a later reply carries an element (the
  server's rule decides what is answerable; a refused answer is just text).
- **WhatsApp ids:** a button or row id is `<element id>/<choice id>`, or `<element id>/<role>/<choice id>` for a
  form's choice field (at most about 150 characters with the caps above), so a press maps back without state.
  `accept` turns `interactive.button_reply` / `list_reply` into an `Arrival` with a new `answer` field and its
  `title` as text; `nfm_reply` and other types are still skipped. A body over 1024 characters goes as a list (4096)
  or, past that, as text with numbers; it is never cut. `Platform` (a public trait in channel-http) gains
  `reply_with(&self, transport, to, reply: &Reply, labels: &Labels)` defaulting to `reply(…, &fallback_text)`.

### Labels

"Continue", "Not now", "Confirm", "Cancel", the list button "Choose" and "Please send" are the engine's own words, and
the first shop is Czech. They come from the company config (C-D4): `[chat.labels]`, English by default, each at most
20 characters. A detail's label and its options' labels are the company's own, written in the flow editor.

### The flow editor and the test chat (coordinated with `one-app-ui`)

- **Per-detail input types** are edited in the editor's roles section: each role gets a label and an input type, and
  a `Choice` its options (id and label), with the validator's errors and warnings shown at save. On `main` that is
  `app/src/admin/flows.html` (`buildRolesForm`); on `one-app-ui` it is `app/src/admin/ui/flows.js`. This plan does
  not edit either until `one-app-ui` is merged into main: CE-4 starts after that merge, and asks first if it has
  not happened.
- **The test chat** turns elements on for itself, returns the reply's `elements` beside `reply`, draws them as the
  web chat does, posts presses and form values as `answer`, and its step list shows `answered` and `offered` lines.
- **The sample flows stay without `inputs`** (owner, 4 Dec: "Leave to CE-4 editor", replacing the hand-written
  inputs planned here for CE-2). `returns` gets its inputs (order number as text, email as email, reason as a choice)
  through the flow editor in CE-4, which is also its first real use; the CE-1 test that the samples carry none stays.

## Decisions (owner)

Approved 3 Dec 2026: every row as proposed, so C-D2 (a) (CE-0 is not run), C-D4 (a) and C-D5 (a). C-D11 added and
decided 4 Dec.

| # | Question | Proposed |
|---|---|---|
| C-D1 | The core types and the port change | **Approve the "New public items" below.** Additive: no existing `Channel` impl other than the two wrappers and no `run_turn` caller changes; old logs and flow files read as before |
| C-D2 | A "Continue" press | **Resume in code, no Jev call** (the press means one thing; the offer was made in code, so the answer is taken in code). Option (b): send the label to Jev as text, as a typed "yes" is today; then CE-0 measures Jev on the exact labels first ("Not now" must never resume) |
| C-D3 | A tool for the model to offer choices | **No**, for the reasons in Design. Revisit after CE-5 |
| C-D4 | The engine's labels | **Company config `[chat.labels]`**, English defaults; shown in the Bot tab once `one-app-ui` is merged. Option (b): English only for now |
| C-D5 | Which details get a form field | **Only roles with an input defined** (opt-in per detail). Option (b): every required role as a text field by default, labelled from its role name |
| C-D6 | Forms on WhatsApp | **Today's one-question-at-a-time**, with a choice-type detail as buttons or a list. WhatsApp Flows need a verified business and a flow published at Meta per form (so per flow version): not in this plan |
| C-D7 | Product cards | **Later (CE-6), with its own approval**: the catalogue tools return prose only, so cards need structured tool output, a public type change |
| C-D8 | How often a form is shown | **When the flow starts waiting, and when what it waits for changes**; between those it stays answerable but is not shown again. Amended 4 Dec (owner: "Fix 1: hidden form"): also shown again once another element was shown since it, since a page greys an older form then |
| C-D9 | Channels declaring what they draw | **Not now**: the engine offers the same everywhere and each channel draws down. Add a recorded per-message capability only if the live checks need it |
| C-D10 | Turning it on | **Per company `[chat] elements`, off by default**, on in the test chat; production only after CE-4's live check, knowing a rollback past CE-2 cannot read those sessions |
| C-D11 | The confirm pair on a text-only channel (4 Dec, found in CE-2a: "1. Confirm" invited a "1" that must not confirm) | **Unnumbered, "Confirm / Cancel"; a typed word goes to the model as a typed "yes" does.** Owner, 4 Dec: "Unnumbered, model reads". Option (b), numbered with a typed "1" confirming, was not taken |

## New public items (approval needed before code)

- `nscore::chat` (new module): `Reply` (+ `fallback_text`), `Element`, `ElementId`, `Shape` (`Choices`, `Form`),
  `Choice`, `Field`, `Input` (+ `check`), `BadValue`, `Offer`, `Purpose`, `Answer`, `Given`, `Labels`.
  Serde-derived where stored in events.
- `Incoming::answer: Option<Answer>` and `Incoming::text(session, text)`.
- `Channel::send_reply` (default method).
- `EventKind::Answered { answer, typed }` and `EventKind::Offered { offers }`. Old logs have neither.
- `FlowWhy::Answered`, serialized `answered`.
- `FlowDef::inputs`, `nscore::flow::DetailInput`, new `FlowError` variants, `FlowDef::warnings()`.
- `Engine::run_turn_full`; `SessionState::offers`; `ReplayOptions::{flow, labels}`; `Doubles::answers`; the
  engine's config gains `chat_elements: bool` and `labels: Labels`.
- `channel-hub`: sinks and `deliver` carry `Arc<Outgoing>`, a new public struct `{ reply: Reply, labels: Labels }`
  (owner 4 Dec, in place of `Arc<Reply>`); `attach` returns a receiver of them.
- `channel-http`: `Platform::reply_with` (default method); `Arrival::answer`; the wire fields `elements` (out) and
  `answer` (in), shared with `channel-tcp`.
- Config: `[chat] elements` (C-D10) and `[chat.labels]` (C-D4).
- No new dependency and no new crate.

## Existing tests this changes (approval needed)

- **Mechanical, no assertion changes:**
  - the 138 `Incoming { session, text }` literals in 26 files (tests in `engine/tests/*`,
    `channel-http/tests/wire.rs`, `channel-tcp/tests/wire.rs`, `app/tests/*`, and in-crate tests) become
    `Incoming::text(..)`;
  - the three hub tests that call `attach` read `reply.text` where they read the `String`;
  - the `kind_name` helpers in `crates/engine/tests/turn_loop.rs:265-287` and `act_or_answer.rs:106-128` gain two
    arms; the exhaustive matches in `crates/engine/src/state.rs:76-252`, `replay.rs` and
    `crates/evolution/src/mine.rs:397-440` likewise (code, not tests).
- **Unchanged by design:** every wire test (`elements` is left out when empty); `run_turn`'s callers; the
  `a_reply_is_a_graph_call_with_the_companys_own_token` body (a reply with no elements is still `type: text`);
  `a_status_callback_is_accepted_and_carries_no_message` (statuses still carry no turn). Its doc line "non-text
  messages carry no turn" changes to "non-text messages other than a button or list reply".
- **Engine:** no existing assertion changes, because elements are off by default (C-D10) and no existing test turns
  them on. The confirmation tests (`turn_loop.rs`) and the pause tests (`flow_pause.rs`) take today's path.
- If a step finds any other test affected, it stops and asks.

## Steps

The smallest useful slice is CE-1 to CE-4: confirm / cancel and continue / not now buttons, and a form for a flow's
missing details, in the web chat and the test chat. Each step ends with `node scripts/verify.mjs`.

### CE-0. Measure Jev on the labels (only if C-D2 (b))
Files: none committed. FC-1's script, rerun on the nudge's question followed by each label in English and Czech,
the pause live: "Continue" must resume (at least 9 of 10), "Not now" must not (0 of 10). About $0.01. If a bar is
missed, stop and report.

### CE-1. The types and the port (core, engine plumbing, no behaviour)
Files: `crates/core/src/chat.rs` (new), `action.rs`, `traits.rs`, `event.rs`, `flow.rs`, `lib.rs`;
`crates/engine/src/replay.rs` (`normalize`, `doubles_from`, `ReplayOptions`), `state.rs`, `dispatch.rs`,
`turn/run.rs` (`run_turn_full`, always no elements), `turn/config.rs`; `crates/evolution/src/mine.rs`,
`symbolic.rs`, `notes.rs`; `app/src/registry/stats.rs` and `crates/components-std/src/desktop_channel.rs` (the
wrappers delegate `send_reply`); `app/src/config.rs` (`[chat]`, labels checked at load); the 26 files with
`Incoming` literals; `docs/flows-spec.md` (the `inputs` field).
- Tests: serde round trips of every new type; an old log (no `Answered`/`Offered`) folds and replays as before; a v1
  flow file and every sample flow round-trip byte-for-byte; `Input::check` for each type (valid, invalid, the length
  caps); `validate` errors and `warnings` for `inputs`; `fallback_text` with English and Czech labels; the default
  `send_reply` sends `fallback_text`; both wrappers pass `send_reply` through; `run_turn` and `run_turn_full` give
  the same text; a label over 20 characters is refused at load.

### CE-2a. Confirm and cancel (engine)
Files: `crates/engine/src/turn/run.rs`, `turn/tools.rs`, `turn/legal.rs`, `state.rs`, a new
`crates/engine/tests/chat_elements.rs`.
- Tests (elements on): a staged action's reply offers confirm / cancel; Confirm runs it with no emitter call for it
  and no `Proposed`; Cancel cannot confirm even if the model proposes `confirm_pending`; a Confirm one turn late is
  plain text; a typed "1" after the offer is text; a replayed Confirm session has no divergence; with elements off,
  nothing is offered and an answer is text.

### CE-2b. Continue and not now (engine, core)
Files: as CE-2a, and `crates/core/src/flow.rs` (`FlowWhy::Answered`).
- Tests: the pause turn offers continue / not now; Continue resumes with no classifier call (a classifier double that
  fails if called) and clears the pause; Continue while another flow waits records `Interrupted` and swaps the
  pause; Not now keeps rest, no call, no second offer; a typed "1" is Continue; a turn with both a pause offer and a
  waiting flow carries one element; a replayed session with Continue has no divergence.

### CE-2c. Forms and choice details (engine, app sample flows)
Files: as CE-2a, `turn/builtins.rs` (`Input::check` on the model's fill, choice options in the note),
`crates/engine/src/router.rs` callers in `turn/routing.rs`, the sample flows' `inputs`, `app/src/factory.rs` (labels
and the switch into `EngineConfig`).
- Tests: a flow waiting for two roles with inputs offers a form, not repeated next turn if nothing changed and still
  answerable after a side question, shown again with one field after one is given in text; a role without an input
  gets no field; a full valid form fills both facts with no model extraction, grounded (confidence 1.0) also under
  `remember_residual = never`, and the unlocked tool is offered on the first iteration **with `KeywordRouter` on**;
  an invalid email is not stored and the note says so; a form naming another role, or `admin.password`, writes
  nothing; a choice press stores the option id with `Transform` provenance; the model's `remember_fact` of a typed
  option label stores the id; "2 kusy" is text; a replay with non-default labels and a single flow (`ReplayOptions
  ::flow`) has no divergence.

### CE-3. Web chat, the socket and the HTTP routes (channel-hub, channel-http, channel-tcp)
Files: `crates/channel-hub/src/outbound.rs`, `tenant.rs`; `crates/channel-http/src/wire.rs`, `chat.rs`,
`messages.rs`, `hooks.rs` (carries `Reply`, still text to the platform until CE-5); `crates/channel-tcp` (the shared
wire); `examples/web-chat.html` (buttons, a list look past 3, a form with typed inputs, disabled once a later reply
carries an element, `textContent` only).
- Tests: wire round trips with and without `elements`/`answer` (old frames unchanged); a reply with elements reaches
  two windows on one session; an `answer` frame reaches the engine as an `Incoming` with the answer; a malformed
  `answer` is ignored like a malformed frame; **through the registry** (`CountedChannel` in place), a company's reply
  reaches the window with its elements. The page checked in a browser (headless Chrome, as one-app-ui's passes),
  against a flow with inputs written for the check (the sample flows carry none until CE-4's editor).

### CE-4. The test chat and the flow editor (app), after `one-app-ui` is merged
Files: `app/src/admin/try_chat.rs` (elements on, `run_turn_full`, `elements` in the response, `answer` in the
request, `answered` and `offered` steps); `app/src/admin/ui/flows.js` and `app.css` (the test chat's drawing; the
roles section's input editor with the validator's messages); the `[chat]` fields in the Bot tab (`schema.rs`).
- Tests: `/api/try/turn` returns `elements` for a waiting flow with inputs and accepts an `answer`; a flow saved with
  `inputs` round-trips through the editor's save; an invalid `inputs` entry is refused with the validator's message.
- **Live check** on `openai/gpt-5.6-luna`, company set with `triage` at rest: `returns` with the form (fill it, one
  invalid email, then a fix; a side question between showing and filling); a side question, then Continue; a second
  conversation with Not now; `forget_all` with Confirm and with Cancel. Watch whether the model's text and the form
  read well together (C-D9). Logged here with screenshots. Production's switch (C-D10) is the owner's call after it.

### CE-5. WhatsApp buttons and lists (channel-http)
Files: `crates/channel-http/src/whatsapp.rs`, `platform.rs`, `hooks.rs`.
- `reply_with`: choices as reply buttons or a list within Meta's limits, else numbered text; a form's first choice
  field likewise, otherwise not drawn. `accept`: `button_reply`/`list_reply` → an `Arrival` with the answer.
- Tests: the Graph bodies for 2, 3, 4 and 11 options, a 21-character label and a 1100-character body (mock
  transport); a `button_reply` and a `list_reply` delivery become answers, including a form's choice field; an
  `nfm_reply` and an image are still skipped; the id round trips.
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
- A catch-all event kind so older binaries can skip new ones (would make C-D10's rollback limit go away; its own
  change to `event.rs` and the store).

## Risks

- **The port change's ripple.** 138 literals, the hub's sink type, two wrappers. Additive defaults keep the other
  impls and the `run_turn` callers unchanged; the rest is one mechanical commit in CE-1, checked by verify. A wrapper
  missed later would silently send text only: CE-3's registry test catches the two that exist.
- **Rollback.** Once a company's switch is on, a binary from before CE-2 cannot open its sessions that showed an
  element. Hence C-D10.
- **Replay drift.** A replay without the company's flow and labels diverges on `Offered`, and the session drops out of
  the learned-rules gate. CE-1 carries them through `ReplayOptions`; CE-2c tests it.
- **The text and the form disagree.** The model, told to ask one at a time, asks for one detail while the form shows
  three. Harmless but odd; CE-4's live check decides whether the note changes on form turns, which would need C-D9.
- **Forms on channels that cannot draw them** are dropped silently; the reply text asks anyway. The terminal shows
  the "please send" line after the model's own question.
- **A typed number misread.** "2" is taken as option 2 only when it is the whole message and exactly one choice
  element is live; never for a confirmation.
- **Untrusted labels.** Flow labels are the company's; catalogue text (cards) is not trusted at all. Pages draw with
  `textContent`; WhatsApp gets plain strings.
- **`one-app-ui`.** CE-4 edits `ui/flows.js` and `schema.rs`, which that branch owns until it merges. CE-4 waits.
  CE-1 to CE-3 touch none of its files (it does not touch `config.rs`, `factory.rs` or the sample flows).
- **Production sets.** Continue / not now appear only with a set of two or more flows, which today means the test
  chat (flow-switching D4). Confirm / cancel and forms work with one flow, in production too.
- **verify on this PC** fails today on cargo-deny's RUSTSEC advisories (one-app-ui's Log, 3 Dec), on main as well.
  Each step reports it rather than skipping it.

## Progress

- [x] Fable review (3 Dec, approve with changes, taken in)
- [x] Owner's decisions C-D1 to C-D10, the new public items and the test changes (3 Dec, as proposed)
- [x] CE-1, the types and the port (4 Dec; no behaviour: nothing offers an element yet)
- [x] CE-2a, confirm and cancel (4 Dec)
- [x] CE-2b, continue and not now (4 Dec)
- [x] CE-2c (engine, the evolution pass and the switch; 4 Dec). Sample flows keep no `inputs`: the owner
  chose to add them through the editor in CE-4
- [x] CE-3 (hub, web chat, socket; 4 Dec)
- [x] CE-4 (test chat, editor, Bot tab; live check 4 Dec). Four findings (Log, 4 Dec): 1 fixed 4 Dec (C-D8
  amended); 2 to 4 approved by the owner 7 Dec with the options the Log gives (2: no resume offer on the turn a
  Continue answered; 3: a press's readable form names what it answers, e.g. "Not now (order status)"; 4: a note
  line on form turns names the form's fields). To build as CE-4b, with its own short plan; the production switch
  stays off until they are built and live-checked
- [ ] CE-4b (findings 2 to 4): built 7 Dec on branch `ce4b` (`4abef6b`, `0a4acfb`, `d39267e`), `verify` green; the
  live check (CE-4b-4) is not run yet
- [ ] CE-5 (WhatsApp). CE-0 not needed (C-D2 (a)); CE-6 later, with its own approval

## CE-4b plan (drafted 7 Dec, approved by the owner 7 Dec as recommended)

State: **approved 7 Dec** (owner: "Approve as recommended": C-D12 to C-D16 as recommended, the six assertion edits of C-D15), building on branch `ce4b`. Findings 2, 3 and 4 of the 4 Dec live check, approved 7 Dec with the Log's options; C-D12 to C-D16
below are what is still open. Code read on `main` at `83fe5c7` (line numbers are that commit's); nothing built or run.

Scope: engine only, three files: `crates/engine/src/turn/elements.rs`, `crates/engine/src/turn/run.rs`,
`crates/engine/tests/chat_elements.rs`. No public item, trait, dependency, config key or persisted format in any step:
every new function is private to `nsengine::turn`, and no event kind or field is added. Out of scope: the pause
rules in `nscore::flow`, the pages, WhatsApp (CE-5), `FlowDef::note`'s wording.

Text above that this builds on and is now stale, read as corrected here:
- "per company" in "A switch" and C-D10: `[chat]` is process-wide since the single-company work (read at
  `app/src/factory.rs:656`); the test chat still turns elements on for itself (`app/src/admin/try_chat.rs:431`).
  Session ids are `{bot}/{channel}/{subject}`; nothing here depends on their shape.
- Design, Answers, "Recorded": a press's `UserSaid` is no longer the bare label (step 2).
- Risks, "would need C-D9": step 3's line is worded so that it does not (C-D15).
- The 4 Dec live checks ran luna; the owner's model is now OpenRouter `anthropic/claude-haiku-5.5`.

### Decisions for the owner

| # | Question | Recommended |
|---|---|---|
| C-D12 | Finding 2 names Continue. A form answered for a paused flow puts it back on the same way (`Meaning::Details { resumes: true }`) and swaps and nudges the same way | **The same rule for both**: no resume offer on a turn whose answer put a paused flow back on |
| C-D13 | What a press is named after. Flows and actions have an id and no title: `order_status`, `forget_all` | **The id with `_` as a space**: "Not now (order status)", "Confirm (forget all)", so not the example's "forget everything". A `title` on flows and actions is a file-format and public-field change, not taken |
| C-D14 | The form line's wording, and C-D9 | **Channel-neutral, no C-D9**: it says the details are asked for together, not that a form is drawn. True today on every channel (a channel that cannot draw the form prints "Please send: ...", `chat.rs:36`, `channel-http/src/hooks.rs:133`). CE-5 must keep that line for a form it does not draw, or take C-D9 then |
| C-D15 | Six existing assertions change (listed in steps 1 and 2) | **Yes to each** |
| C-D16 | The second pass's cascade (below) is not covered by finding 2 | **Leave it, look again in this live check**; a pause-rule change gets its own plan |

Replay, for all three (as C-D8's fix): everything stays a pure function of the log, the flows and the labels, so new
sessions replay clean. Test-chat sessions recorded before this diverge on replay: on `Offered` where a Continue met
another waiting flow (step 1), and on `UserSaid` wherever Confirm, Cancel, Continue or Not now was pressed or typed
as a number (step 2, wider than C-D8's). Production's switch was off, so no production log holds either. Step 3
changes the prompt only: nothing `normalize` compares (`replay.rs:39-53` leaves `ModelCall` out).

**The second pass's cascade (C-D16).** In conversation C nothing was pressed on the turn that went wrong: a typed
general question left `order_status`, which waited for its own details, so the ordinary interrupt rule paused it
(replacing the `returns` pause, one at a time) and offered it back, and the model wrote about the return. Step 1
only acts on a turn that answered an element, so it covers conversation A's half (Continue, swap, nudge) and not
this. Step 2 may help the text (the history then reads "Not now (returns)"), unproven. The cause is that Jev sends
a how-to question to a flow with required details, which then waits. Options if the live check still shows it: (a) a
flow that has stored nothing since it was put on ends instead of pausing when left, and the older pause is kept (a
change to `FlowSet::decide` and the fold, replay changes for sets, own plan); (b) the flow's description and Jev's
threshold, which is configuration.

Invariants kept: with elements off nothing changes (step 1 needs an accepted answer, step 2 is inside `accept`, step
3 is gated on `cfg.chat_elements`), so production prompts stay byte for byte; an answer's text is still composed from
the engine's own offer and the log, never the client's words; `Fill.span` is untouched (details answers are not
changed); one element per reply, Confirm, then Resume, then Details. No port is touched.

Each step is one builder run and one commit on branch `ce-4b` (from `main`). Gate for each, after checking once for
a running `cargo` or `rustc`: `cargo fmt -p ns-engine`, `cargo test -p ns-engine --target-dir ../t-ce4b -j 8`, then
`node scripts/verify.mjs` with its output pasted. No existing assertion is edited beyond the six of C-D15; if another
fails, stop and report. Step 1 leaves `Paused::turn_seen` (test harness) for step 3; nothing else is shared.

### CE-4b-1. No resume offer on a turn that put a paused flow back on (finding 2)

**Start here**
- Read first (about 400 lines): `elements.rs:99-125` (`Meaning`), `:425-446` (`resume`); `run.rs:129-151`,
  `:305-327`, `:840-860`, `:876-893`, `:1010-1025`, `:1318-1354` (`pause_nudge`); tests `chat_elements.rs:654-765`
  (`Paused`), `:834-859`, `:1013-1052` (`Script`).
- Edit, in order:
  1. `elements.rs`, `impl Meaning`: `pub(super) fn resumes_a_paused_flow(&self) -> bool`, true for `Resume` and for
     `Details { resumes: true, .. }` (only `Resume` if C-D12 is no).
  2. `run.rs`: after `:151`, `let resumed = meaning.as_ref().is_some_and(elements::Meaning::resumes_a_paused_flow)`.
     `pause_nudge` (`:1324`) gains `resumed: bool` and returns `None` first when it is set; its three callers
     (`:311`, `:844`, `:879`) pass it. `elements::resume` and the fold are not touched.
- Behaviour: on such a turn the note has no "was in the middle of" line and `nudged` is `None`, so `4b` (`:1010`)
  falls through to `details_due`: the reply carries the resumed flow's form again when it has inputs (C-D8 as
  amended, another element was shown since), else nothing. The flow that was left is still recorded `Interrupted`
  and is still the pause for `PAUSE_TURNS` (3) turns, unoffered: its own form stays answerable, a typed return goes
  through Jev, and the nudge for it can still come on a later turn that completes it. Simpler options not taken:
  dropping only the buttons (the text would still ask the question), and not pausing the left flow at all (changes
  `FlowDecided` and loses its answerable form).
- Existing assertion changed (1): `continue_while_another_flow_waits_swaps_the_pause`, `:857`
  `assert_eq!(reply.elements, vec![resume_pair("3-1")])` becomes `assert!(reply.elements.is_empty())`, and its doc
  comment's "so the reply offers it back". Its decision and pause assertions stay.
- New tests (set: a `form_flow` A and a `city_flow` B; A on with form `1-1`, a side question to B, pair `2-1`):
  1. `continue_while_another_waits_shows_the_resumed_flows_form_and_no_second_pair`: Continue gives decision
     `(A, Interrupted)`, pause B since 3, `reply.elements` is A's form as `3-1`, no guidance line of that turn
     contains "was in the middle of" (through a new `Paused::turn_seen`, built like `Form::turn` with `Script`;
     `Paused::turn` stays as it is). A typed turn 4 that Jev keeps on A carries no element. The session replays.
     Catches: the question left in the text with its buttons gone; the nudge arriving one turn late.
  2. `a_form_answered_for_a_paused_flow_while_another_waits_offers_nothing_back` (C-D12): the form `1-1` answered
     on turn 3 instead; decision `(A, Interrupted)`, pause B since 3, no resume pair, both details remembered,
     replays.
  Must pass unchanged: `the_turn_that_pauses_a_flow_offers_continue_and_not_now`,
  `a_form_answered_after_a_side_question_resumes_its_flow` (they catch the ordinary nudge being lost).
- Stop: gate green, commit "CE-4b-1".

### CE-4b-2. A press says what it answers (finding 3)

**Start here**
- Read first (about 340 lines): `elements.rs:78-125`, `:227-291` (`accept`), `:460-476` (`staged`); tests
  `chat_elements.rs:76-137`, `:258-300`, `:343-358`, `:801-832`, `:861-912`.
- Edit `elements.rs` only:
  1. private `fn named(label: &str, id: &str) -> String`: `"{label} ({what})"` where `what` is `id` with `_` as a
     space, trimmed; the bare label when `what` is empty.
  2. `accept`, Resume arm (`:273`): the name is the offer's `flow`. Confirm arm (`:252`): the staged `Proposed` is
     looked up once for both options; Confirm still returns `None` without it, Cancel is still accepted and falls
     back to the bare label; the name is `proposal.action`.
  3. `:288`: `said: named(&choice.label, ..)`. `accept_details` is not touched: a form or a detail choice already
     says what it is, and `Fill.span` indexes that text.
- Behaviour: the `UserSaid` of these four presses (and of a typed option number) reads "Not now (order status)",
  "Continue (returns)", "Confirm (forget all)", "Cancel (forget all)". The label is the company's (`[chat.labels]`),
  the name is the id, so a Czech label gives "Teď ne (order status)". Readers of that text: the model (window and
  history), Jev's `turns_before` on the next turn, the press turn's recall query, the test chat's step ("answered:
  Not now (order status)", `try_chat.rs:537`, no app change), the evolution pass's user texts. No format change;
  the content of `UserSaid.text` changes for these presses. Not taken: saying it in the turn's note instead (the
  Log's other option), since later turns and Jev would still read a bare label.
- Existing assertions changed (5), all the recorded text of a press:
  - `a_confirm_press_runs_the_staged_action_with_no_emitter_call_for_it`, `:289`: "Confirm" to "Confirm (wipe)"
  - `a_cancel_press_cannot_confirm_even_when_the_model_proposes_it`, `:354`: "Cancel" to "Cancel (wipe)"
  - `continue_puts_the_paused_flow_back_without_asking_the_classifier`, `:826`: "Continue" to "Continue (weather)"
  - `not_now_keeps_what_is_on_asks_nothing_and_offers_nothing_again`, `:879`: "Not now" to "Not now (weather)"
  - `a_typed_number_answers_the_live_choice`, the table at `:888-889` read at `:901`: the same two texts
  Not changed: `:387` and `:453` (a late or switched-off press is the client's text), `:1274`, `:1437`, `:1456`
  (details answers), `engine/src/replay.rs:632-663` (hand-built events).
- New tests:
  1. `a_press_is_recorded_with_the_flow_or_action_it_answers`: Czech labels (`czech()`), the four presses, and a
     flow id with an underscore; asserts each `UserSaid`. Catches: a name taken from the client, a label lost.
  2. a unit test of `named` in `elements.rs` (`#[cfg(test)]`): an empty id gives the bare label.
  Replay is covered by tests that already end in a replay: `a_recorded_confirm_press_replays_with_no_divergence` and
  `asks_again_and_replays` in the four tests above.
- Stop: gate green, commit "CE-4b-2".

### CE-4b-3. A form turn's note names what the form asks for (finding 4)

**Start here**
- Read first (about 430 lines): `run.rs:305-327`, `:840-899`, `:992-1036` (`4b`), `:1407-1450` (`flow_note`),
  `:1476-1505` (`details_due`); `elements.rs:161-214`; tests `chat_elements.rs:963-981`, `:1013-1052`, `:1076-1124`,
  `:1231-1258`.
- Edit, in order:
  1. `elements.rs`: `pub(super) fn form_line(offer: &Offer) -> Option<String>`: `None` unless the shape is a `Form`
     with fields; else the line, with each field's label in the form's order.
  2. `run.rs`: a free `fn last_shown(events) -> Vec<Offer>` taken from `:1001-1009`, used by `4b` and by a new
     method `form_due(&self, events, turn, decided, offer, nudged: bool) -> Option<String>`: `None` when
     `!self.cfg.chat_elements` or `nudged`; else `details_due(&fold(events), &last_shown(events), turn, decided,
     offer)` through `form_line`.
  3. `flow_note` (`:1412`) gains `form: Option<String>`, added after the flow's own lines and before the nudge. The
     three places that build the note (`:322`, `:853`, `:888`) pass `form_due` for the offer, `decided` and `nudged`
     they already hold.
- The line (C-D14): "Under this reply the customer is asked for these together: Email, Order number, Reason. In this
  reply ask for them together in one short sentence, not one at a time." A single choice detail gets no line: the
  model asks for that one detail anyway. `FlowDef::note` ("one at a time") is not changed: it is `core`, and also
  the prompt with elements off.
- Why the line and the element agree: the reply is the emitter call's own answer, and each call reads the note as
  last built; the note is rebuilt wherever `flow_offer` or `decided` change (`:305`, `:842`, `:877`), and nothing
  after the last rebuild appends an `Offered`. Where `4b` picks Confirm instead, the turn settled `Verbatim`
  (`tools.rs:101`, `builtins.rs:609-614`), so no model wrote under the line. Cost: one more `fold` per note build,
  linear in one session's events, as each iteration already does.
- Existing assertions changed: none found (the guidance is only read with `contains`, `:1405-1411`).
- New tests (`Form` harness, whose `Script` records each call's guidance):
  1. `a_form_turn_tells_the_model_what_the_form_asks_for`: turn 1's guidance has the line with "Order number,
     Email" and the reply carries that form; turn 2 ("hmm", no form again) has no such line.
  2. `the_form_line_follows_a_detail_stored_in_the_turn`: the script stores one role, then answers; the last call's
     line names exactly the fields of `reply.elements[0]`. Catches: the note and `4b` drifting apart.
  3. `a_single_choice_detail_and_a_switch_off_get_no_form_line`.
  4. with `Paused::turn_seen`: a turn that offers a paused flow back has the nudge and no form line; a Continue
     turn's last guidance names the resumed flow's fields (conversation A, end to end).
- Stop: gate green, commit "CE-4b-3".

### CE-4b-4. Live check, then the docs commit

The admin test chat on this build, model OpenRouter `anthropic/claude-haiku-5.5`, Jev as on 4 Dec, the editor's
`returns` and `order_status` inputs as then; screenshots under `target/ce4b-live/`. Only a real model can show:
- conversation A (return request, "Where do I find my order number?", Continue): one reply about the return, the
  `returns` form live under it, no second pair; the step reads "answered: Continue (returns)";
- conversation C (Not now, then a general question): the reply reads the press right, and what the cascade of C-D16
  looks like now;
- `forget_all` with Confirm and with Cancel: the reply is about that action and in the conversation's language,
  and the model does not repeat the bracket oddly;
- the first form turn: the text asks for all three details together, and still stores a detail typed in text.
Then one docs commit: this plan's Log, Progress and the C-D rows, `docs/plans/README.md`, `docs/flows-spec.md:80-82`
(Continue no longer offers the left flow back). Production's switch stays the owner's call (C-D10).

Not verified: nothing was compiled or run, so the test lists come from reading and from a grep of `crates/` and
`app/` for the labels; how the evolution pass's repeat check (`evolution/src/evaluate.rs:146`) reads the same press
twice; whether test-chat sessions reach the evolution pass at all; that `proposal.action` is always the name the
tool ran under (it is the raw `Proposed`, before the alias repairs); how Haiku 5.5 words a reply under the new line.

## Log

- 2026-12-03. Draft, from the owner's question. Code read on `main` at `312ae8a`, `one-app-ui` at `5af0751`
  (UI-3). Meta's limits read from its developer docs the same day (one research agent; numbers quoted from the
  pages, the unconfirmed ones marked). Nothing run.
- 2026-12-03. Fable's review (code read, nothing run): approve with changes. All nine taken in:
  1. the wrappers `CountedChannel` and `WithDesktop` override `send_reply` and delegate, tested through the
     registry; the `attach` callers corrected;
  2. replay carries the single flow and the labels (`ReplayOptions`), the evolution pass passes them, `normalize`'s
     lines for `Offered` and `Answered` are written down;
  3. form and choice fills are written by the engine with stated provenance (grounded, confidence 1.0, never
     residual), and the engine-made confirm is designed here (no `Proposed`, `Confirmed` after `Answered`, `Ctx.pid`
     the staged proposal's);
  4. C-D8 changed: a detail offer stays answerable while it is the flow's latest and the flow waits; Confirm and
     Resume stay one turn;
  5. typed numbers record the raw text and replay it as text; never for a confirmation;
  6. one element per reply by priority; a form's choice field on WhatsApp; the socket carries `elements` on the
     shared wire;
  7. rollback: the per-company switch, off by default (C-D10), and the limit under Risks;
  8. an accepted answer routes `Task`, tested with `KeywordRouter`;
  9. the missing public items (`Arrival::answer`, `ReplayOptions`, `Doubles`, `SessionState::offers`, the
     `FlowError` variants and `FlowDef::warnings`, the `choose` and `please_send` labels), files and test helpers.
  Also taken: `Input::check` on the model's own fills and a choice's options in the note; `purpose` kept beside the
  element (`Offer`); Continue while another flow waits swaps the pause; a single production flow writes no
  `FlowDecided`; bodies over 1024 are never cut; option ids capped; labels checked at 20 characters; `check`'s length
  caps; CE-2 split into three. Counts corrected to 138 literals and 125 callers.
- 2026-12-03. **Approved** by the owner: "yes" to "Approve the chat-elements plan as recommended?". C-D1 to C-D10
  take the proposed answer, and the new public items and the listed test changes are approved. CE-0 drops out
  (C-D2 (a)). Next: CE-1.
- 2026-12-03 to 12-04. **CE-1 built.** `117d70e`: the 136 `Incoming` literals become `Incoming::text` (no assertion
  changes). Then: `nscore::chat` (every type in "New public items", `Input::check`, `Labels::check`,
  `fallback_text`), `Incoming::answer`, `Channel::send_reply` (default: the fallback text), `EventKind::{Offered,
  Answered}`, `FlowDef::inputs` with `validate` errors and `warnings()`; `run_turn_full` (always no elements) and
  `dispatch` sending through `send_reply`; `EngineConfig::{chat_elements, labels}`, set from the company's
  `[chat]` in `factory.rs` (it changes nothing until CE-2); `normalize`, `doubles_from` (`Doubles::answers`,
  `incomings`), `ReplayOptions::{flow, labels}`, the `fold`/`mine` arms, the notes probe feeding answers; both
  wrappers (`CountedChannel`, `WithDesktop`) pass `send_reply` through; `[chat]` with labels checked as they are
  read, so a base file, an overlay and a settings save all refuse a label over 20 characters; `docs/flows-spec.md`
  documents `inputs`. The two `kind_name` helpers gained two arms, as approved.
  - **One deferral:** the evolution pass still replays with no single flow and the default labels
    (`symbolic.rs`, a `shortcut:` comment). Exact while nothing is offered; passing the company's needs a
    company-aware `verify_patch`, so it moves to CE-2c, where its test already is, before any switch can be on.
  - Tests added: the core files `tests/chat.rs` and `tests/flow_inputs.rs` (round trips, documented JSON, every
    `check` rule, labels, fallback text in English and Czech, the default `send_reply`, every sample flow
    round-tripping with no inputs, `validate` and `warnings`); `run_turn` and `run_turn_full` give the same text,
    no elements and the same log; `doubles_from` pairs pressed and typed answers; `normalize`'s two new lines; both
    wrappers pass a reply on whole (the badge gets the fallback, the counter counts it); `[chat]` defaults and label
    checks at load. Old logs: every existing replay test still passes unchanged.
  - `node scripts/verify.mjs`: fmt, check-deps, lint-debt (13 of 13), clippy and tests (1613 passed, 0 failed, 8
    ignored) ok; **failed at cargo-deny** on 9 RUSTSEC advisories (rustls, tokio, libsqlite3-sys, url), the same
    failure as on main. Not fixed here (outside this plan).
- 2026-12-04. **CE-2a built: confirm and cancel.** With `chat_elements` on, a turn that stages an action (a
  registered irreversible tool or `forget_all`) ends with `Offered` (element `<turn>-1`, options `confirm` and
  `cancel` in the company's labels, `Purpose::Confirm`) just before `Replied`, and the reply carries it. New
  `crates/engine/src/turn/elements.rs`: the offer and `accept`, which reads an answer against
  `SessionState::offers` (now folded: confirm and continue offers live until the next message, confirm ones not past
  their `Confirmed`, a flow's details offer until that flow offers again) and the pending's own expiry rule.
  Accepted: `UserSaid` is the option's label from the recorded offer, then `Answered`. Confirm runs the staged
  proposal through the same f2-i as the typed path, on the first iteration, with no emitter call and no
  `Proposed`, under the staged proposal's id; `Confirmed` is appended inside that iteration, not before the loop,
  so the router and the flow decision still see the confirmation pending, as for a typed "yes". Cancel takes
  `confirm_pending` out of the legal set for the turn. Anything else (unknown element or option, one turn late, a
  typed "1", elements off) is the channel's text.
  - **Changed from CE-1:** `factory.rs` passes `chat_elements: false` whatever `[chat] elements` says (a
    `shortcut:` comment). With CE-2a an on switch writes real offers, and the evolution pass would replay a
    company's non-default labels wrongly and the hub would send text only. CE-2c reads the switch, once both are
    carried. The labels are still passed.
  - Tests (`crates/engine/tests/chat_elements.rs`, 11, and one `fold` unit test): the offer in Czech labels and
    its place before `Replied`; a Confirm press's turn is exactly `UserSaid, Answered, Confirmed, ToolCalled,
    ToolReturned, Proposed, Settled, Replied`; the press equals the typed "yes" with `Answered` where that has its
    `Proposed`, and the same tool call; Cancel with the model proposing `confirm_pending` is refused as illegal;
    a press one turn late, a typed "1", a forged element and a forged option are text; elements off writes no new
    kind; a recorded press replays with no divergence with default and with Czech labels (`ReplayOptions::labels`);
    the router sees the confirmation pending on a press; with a set of flows the classifier is not asked
    (`kept_waiting`). Replay note: a tool double has no `stage`, so a staged tool that describes its plan cannot
    be replayed exactly; that was so before this plan, and the replay test uses one that does not.
  - `node scripts/verify.mjs`: fmt, check-deps, lint-debt (13 of 13), clippy and tests (1625 passed, 0 failed, 8
    ignored) ok; **failed at cargo-deny** on the same 9 advisories.
- 2026-12-04. **C-D11 decided** by the owner, "Unnumbered, model reads": on a text-only channel the confirm pair is
  one unnumbered line ("Potvrdit / Zrušit"), so the terminal never invites the bare "1" that does not confirm, and a
  typed "confirm" or "yes" goes to the model as before. Built: `nscore::chat::{CONFIRM, CANCEL}` (moved from the
  engine) and `Shape::numbered()`, false only for options exactly `[confirm, cancel]` and for forms; CE-2b's typed
  numbers read the same method. Known edge: a flow choice whose options are exactly that pair is shown unnumbered too
  (it is still answerable by press, and by a typed label through the model). Tests: the pair's fallback in Czech,
  the cases that stay numbered, and the engine's offer falling back unnumbered.
  `node scripts/verify.mjs`: fmt, check-deps, lint-debt (13 of 13), clippy and tests (1626 passed, 0 failed, 8
  ignored) ok; **failed at cargo-deny** on the same 9 advisories.
- 2026-12-04. **CE-2b built: continue and not now.** The turn whose note offers a paused flow back (the nudge,
  which now hands back the flow it names) carries `Offered` with continue / not now (`Purpose::Resume`), unless the
  turn staged an action: one element per reply, confirm first. A press is accepted only while the pause it was made
  for is still the one held, on the next message only (CE-2a's fold rule). `decide_flow` takes the accepted answer
  and asks no classifier: Continue records `FlowDecided { on: paused, why: answered }`, or `interrupted` when the flow
  on still waits and is not the rest flow (it becomes the new pause, and that turn offers it back); a store that
  cannot say whether it waits pauses nothing. Not now keeps what is on, `answered`, and the pause runs out. New
  `FlowWhy::Answered` (serialized `answered`). **Typed numbers:** a whole message "2" or "2." answers the one
  numbered choice live (`Shape::numbered`, so never the confirm pair, C-D11), recorded `Answered { typed: Some(raw) }`
  with the option's label as `UserSaid`; anything else is text. **Routing:** an accepted continue or not now is `Task`
  in `route_turn` itself, without asking the router (a confirm or cancel still routes through the router, which sees
  the confirmation pending). The editor's label for `answered` waits for CE-4. `docs/flows-spec.md` says it under Pause.
  - Tests (`chat_elements.rs`, 8 more, and a core serde test): the pause turn offers the pair (numbered in the text
    fallback); Continue resumes with no classifier call, clears the pause, skips the router, replays; Continue while
    travel waits records `interrupted`, pauses travel since turn 3 and offers it back, one element; Not now keeps
    none on, no call, no second offer, replays; typed "1" and " 2. " answer (raw kept, replays); "3", "0",
    "1 please" and "yes" are text the classifier reads; a press one turn late is text; elements off offers nothing.
  - `node scripts/verify.mjs`: fmt, check-deps, lint-debt (13 of 13), clippy and tests (1635 passed, 0 failed, 8
    ignored) ok; **failed at cargo-deny** on the same 9 advisories.
  - Follow-up the same day: the replay tests of Continue, Continue while travel waits, Not now and the typed numbers
    now add a turn 4 that asks the classifier before replaying, so a decided press cannot take a recorded answer out
    of turn (`RecordedClassifier` reads only decisions with probabilities, or `kept_on_error`; a press has neither).
    All pass.
  - **Carried into CE-2c:** `typed_choice` must apply the same liveness rule `accept` will use for a details offer
    (its flow still waits), or a stale details choice could take a "2", or sit beside a resume offer and make "1"
    text. And when CE-2c reads `[chat] elements` in `factory.rs`, the shortcut comment's hub clause goes: after
    C-D11 and typed numbers the hub's text fallback works, and the evolution pass is the one blocker.
    `node scripts/verify.mjs` again: lint-debt, clippy and tests (1635 passed, 0 failed, 8 ignored) ok; cargo-deny
    fails on the same 9 advisories.
- **4 Dec, CE-2c part 1 (engine: forms and choice details).** `turn/elements.rs`: `details_offer` (only roles with
  an input; the one missing choice is a choice, otherwise one form), `accept` reads a details answer against the flow
  on as the turn begins **or the live paused flow** (`DetailsAt`), for roles the offer asked that are still missing;
  a form naming any other key, or a choice whose role cannot be told exactly, is text; a value its input refuses is
  not written and the note gains "<label> was not valid (<reason>); ask for it again." `typed_choice` now reads only
  the last turn's `Offered` and applies the same liveness. `turn/run.rs`: the engine writes the values itself, as
  `remember_fact` calls right after `Answered` and before routing or the flow decision (`remember_answer` in
  `builtins.rs`, sharing `fact_version` with the model's write): grounded as `UserInput` spans of the composed
  `UserSaid` ("Order number: ZR-1001, Email: …"; a choice id is a `choice` transform of its label), trust `User`,
  confidence 1.0, so `remember_residual = never` has nothing to refuse. A details answer decides the flow like
  Continue (routed `Task`, no classifier): the flow on stays on (`answered`), a paused one is put back on; a single
  flow records no decision. 4b offers Confirm > Resume > Details; a details offer goes out when the flow on starts
  waiting and when the roles it waits for change (shortcut, commented: never again for the same roles, even after a
  forget). With elements on, the model's own `remember_fact` into a role with an input is checked (a choice label
  becomes its id with the `choice` transform; a refused value is malformed), and the note lists a missing choice's
  options. `docs/flows-spec.md` says it under Inputs.
  - Tests (`chat_elements.rs`, 10 more, 29 in all): the form for two roles without the conversational one, not
    repeated; a full valid form fills both facts (spans, confidence 1.0, trust `User`, under `never`), `echo` legal and
    run on the first emitter call under `KeywordRouter`, no `FlowDecided`, replays; one detail given in text offers a
    one-field form and the old form becomes text; an invalid email is not stored and the note says so; a form with
    `admin.password`, with the conversational role, or blank, writes nothing; a single choice is offered as a choice
    and a press stores the id with the `choice` transform (replays); a typed "2" answers it, "2 kusy" is text; the
    model's "wrong item" is stored as `wrong_item`, "broken" is malformed; Czech labels and a single flow replay
    with `ReplayOptions::flow`; a form answered after a side question resumes its paused flow (`answered`, no
    classifier call, the pause cleared, replays after a later classifier turn).
  - Sample flows keep no `inputs`: the CE-1 test `every_sample_flow_round_trips_and_has_no_inputs` asserts it, so
    adding them waits for the owner (drop that half of the test, or add inputs in the editor in CE-4).
  - `node scripts/verify.mjs`: fmt, check-deps, lint-debt (13 of 13), clippy and tests (1645 passed, 0 failed, 8
    ignored) ok; **failed at cargo-deny** on the same 9 advisories (main fixed them on 4 Dec in `162077a`; this
    branch has not merged main yet).
- **4 Dec, CE-2c part 2 (the evolution pass and the switch).** `PassConfig` gains `flow` and `labels`, which
  `build_pass` sets from the company's resolved flow and `[chat]` labels (`pass_config` leaves them empty, since
  they live outside `[evolution]`). The symbolic lane calls a crate-private `verify_patch_with(..., &PassConfig)`;
  `verify_patch` keeps its signature and delegates, so no existing test changed. A recording that offered or
  answered an element replays under the company's flow and labels; one with none replays as before, with no flow,
  so production recordings made before the switch stay baseline-clean. `factory.rs` now reads `[chat] elements`
  (still off by default, C-D10); the shortcut comment is gone.
  - Test (`symbolic.rs`): a company recording with one flow and Czech labels (form, then `wipe` staged behind
    Potvrdit / Zrušit, then a Potvrdit press) is a regression witness under the company's flow and labels, and
    skipped as diverging with no flow, or with the default labels (the press reads as "Confirm").
  - Limits: the pass replays every session under the one flow of the config it was built from. Per company that is
    exact (the registry builds one pass per company); `ns-app evolve` is one tenant. Only the symbolic lane
    replays; the notes lane's live probes still run with elements off, so a probe of a session with elements
    compares text only (as before). The test chat still runs with elements off until CE-4.
  - `node scripts/verify.mjs`: fmt, check-deps, lint-debt (13 of 13), clippy and tests (1646 passed, 0 failed, 8
    ignored) ok; **failed at cargo-deny** on the same 9 advisories.
- **4 Dec, CE-2c review fix.** The note asks the model to store a choice's id, but an id is rarely the customer's
  words, so under `remember_residual = never` it would have been refused as ungrounded. A choice the model stores is
  now grounded in its label where the customer typed it this turn (case ignored), as the `choice` transform of that
  span. And a spelling variant of a detail's key (`customer_email` for `customer.email`) is that detail before the
  check, stored under the slot, so an unchecked value cannot reach it under another spelling.
  - Tests (`chat_elements.rs`, 2 more, 31 in all): the model's id with "They sent the WRONG item" is stored at
    confidence 1.0 from the span of "WRONG item"; `customer_email` with an invalid value is malformed, and with a
    valid one is stored as `customer.email`.
  - `node scripts/verify.mjs`: fmt, check-deps, lint-debt (13 of 13), clippy and tests (1648 passed, 0 failed, 8
    ignored) ok; **failed at cargo-deny** on the same 9 advisories.
- **4 Dec, main merged into the branch** (owner: "Yes, merge main"): `one-app-ui` and the 9 advisory fixes
  (`162077a`), no conflicts. `node scripts/verify.mjs`: all steps passed (fmt, check-deps, lint-debt 13 of 13, node
  checks of `flows.js` and `settings.js`, clippy, tests 1670 passed, 0 failed, 8 ignored, cargo-deny ok).
- **4 Dec, owner's decision on the sample flows** ("Leave to CE-4 editor"): they stay without `inputs`, and the CE-1
  test `every_sample_flow_round_trips_and_has_no_inputs` stays as it is. `returns` gets order number, email and
  reason through the flow editor in CE-4, before its live check; CE-3 checks the web chat page against a flow with
  inputs written for that check.
- **4 Dec, CE-3 (hub, web chat, socket, HTTP routes).** Asked and decided first: the hub's sinks were planned to carry
  `Arc<Reply>`, but the WhatsApp reply path still sends text until CE-5 and that text needs the company's labels
  ("Please send" under a form; CE-5's lists need "Choose"). Owner, asked "How should labels reach it?": **"New Outgoing
  type (Recommended)"**. So `nschannel_hub::Outgoing { reply, labels }` (public, with `Outgoing::text`) is what a sink
  carries; `TenantChannel` overrides `send_reply` and delivers the reply whole with the labels it was given, and `send`
  delivers `Outgoing::text`. The three hub tests read `.reply.text`, same strings.
  - **Wire** (`channel-http/src/wire.rs` and `channel-tcp/src/wire.rs`, one shape kept as two `pub(crate)` copies, as
    the crates already did for `Text` and `Reply`): out gains `elements`, left out when empty, each `{"id", "kind":
    "choices" | "form", "options" | "fields": [{"name", "label", "input", "options"?}]}`, never the purpose; in gains
    `answer`, `{"element", "choice"}` or `{"element", "values"}` (strings only, unknown keys refused). An answer with
    neither or both, or of any other shape, makes the frame malformed: ignored on the socket and the WebSocket, a `400`
    on `POST /v1/messages`. The two `expect("two strings serialize")` are gone: a reply that does not serialize is
    logged and dropped. `messages.rs` answers with the same shape (bytes unchanged without elements); `hooks.rs` sends
    `fallback_text` in the company's words. `Platform::reply_with` and `Arrival::answer` stay with CE-5.
  - **Page** (`crates/channel-http/examples/web-chat.html`): buttons up to 3 options, a list past that, a form with
    typed inputs from a fixed list (`text`, `email`, `date`, `number`; a select for a choice; anything else is
    text), every label through `textContent` or `value`; an older element greys out once a later reply carries one, or
    once answered; a press sends its label as `text`, a form "Label: value, …" and only the filled fields.
    `docs/connecting-clients.md` documents the wire (section 1, and the `POST` body).
  - Tests: `channel-http/tests/wire.rs` 5 more (a reply with choices and one with a form reach two web windows as the
    shared bytes, a plain reply unchanged; a press and a form arrive as `Incoming` with the answer; 4 malformed answers
    ignored and the window stays; a posted answer gets the elements in its response and a malformed one is a 400; a
    WhatsApp reply is the fallback with Czech "Pošlete prosím"); `channel-tcp/tests/wire.rs` 3 more (the same bytes on
    two connections, the answer line, the malformed lines); `registry/mod.rs` 1 (the real hub as the source,
    `CountedChannel` in place: a company's reply with Czech labels reaches the window whole, counted once).
  - Browser check (headless Chrome over CDP, 900 and 380 px): the page against a wire double (a node script serving the
    page and speaking `/chat` with canned replies), not a running shard, so no model was called; the server side of the
    same bytes is what the Rust tests above check. A three-field form (text, email, a select of four) with a label
    `<b>Something else</b>` shown as text; filling two fields sent `{"text":"Order number: ZR-1001, Reason: Wrong
    item","answer":{"element":"1-1","values":{"order":"ZR-1001","reason":"wrong_item"}}}`; the four-option list,
    then the confirm pair as buttons, each greyed out once answered; no console errors. The end-to-end check with a
    real flow and model is CE-4's live check.
  - `node scripts/verify.mjs`: the first run failed one test outside this step,
    `recall_eval::tests::facts_without_a_vector_are_counted` (an extra `OverBudget` fallback, a time budget, while
    another cargo build loaded the machine); it passed alone and in the second run, which passed every step (fmt,
    check-deps, lint-debt 13 of 13, node checks, clippy, tests 1679 passed, 0 failed, 8 ignored, cargo-deny).
- **4 Dec, CE-3 live check against a real shard** (owner: "Run it now"). `ns-app serve` (debug build of this branch)
  with one company `acme`, `[chat] elements = true`, a JWT for subject `ce3b`, and a `returns` flow written for the
  check under `target/ce3-live` (not committed: order number as text, email as email, reason as a choice of four; all
  three required). Emitter and summarizer `openai/gpt-5.6-luna` on OpenRouter, reasoning low. The page
  (`web-chat.html`, served as a file) in headless Chrome over CDP, 900 px, five turns:
  1. "Hi, I want to return something I bought." → "What is your order number?" with a form of all three fields.
  2. Text instead of answering, "The order number is ZR-1001." → the first form greys out; the reply asks for the
     email and carries a new form with only Email and Reason (the order number was taken from the text).
  3. Email and Reason filled and sent → the form greys out, the page shows "Email: jana@example.com, Reason: Wrong
     item"; the reply names all three values.
  4. "Please forget everything you know about me." → the irreversible-action notice with Confirm and Cancel as buttons.
  5. Cancel pressed → both buttons grey out, "Canceled. Nothing has been forgotten."
  No console errors. Not checked: the stored facts in the company's database, the 380 px width, the socket and
  `POST /v1/messages` paths (the Rust tests cover those). A first attempt read the model from `[llm] model`, which
  `serve` ignores (it takes `[llm.emitter]` and `[llm.summarizer]`), so it ran on `openrouter/free`: replies took over
  a minute and one came back as a tool call written out as text (`{"name": "remember_fact", "arguments": …}`), shown
  to the user as is. That is the free model's output, not this step's code; it did not recur on luna. Docs only, no
  code changed, so `verify` was not rerun.
- **4 Dec, CE-4 (test chat and flow editor).** Owner: "Start CE-4".
  - **Test chat** (`app/src/admin/try_chat.rs`): elements on for the test chat whatever `[chat] elements` says, with
    the company's `[chat.labels]`; `run_turn_full`; the response gains `elements` (always an array) in the web chat's
    wire shape beside `reply`, which stays the text; the request takes `answer` under the wire's rules (unknown keys
    refused, exactly one of `choice` and `values`), a malformed one a `400`. The step list gains `offered` ("1-1
    details returns: form email, order_number, reason") and `answered` ("1-1 email, order_number, reason"), and a
    decision whose why is `answered` reads "answered: <what the customer said>". The wire shape is a third private
    copy (`elements_json`, with a `shortcut:` comment): channel-http and channel-tcp keep theirs crate-private, and
    sharing one would be a public type.
  - **Editor** (`ui/flows.js`, `app.css`): the roles form gains "in the chat (buttons and forms)": per role an input
    type (asked in conversation, text, email, date, number, choice), its label, and for a choice its options (id and
    label, "+ option"). `inputs` is left out of the document when no role has one, so an untouched flow is unchanged;
    a role renamed or deleted takes its input with it. The test chat draws elements as `web-chat.html` does
    (`textContent`/`value` only, a list past 3, typed fields from a fixed list, older elements greyed once a later
    reply carries one or once answered) and posts presses and forms as `answer` through the same turn call.
  - **Bot tab** (`schema.rs`): a "Buttons and forms" section, company-owned: `chat.elements` (its help says the
    C-D10 rollback limit) and the six labels; a label over 20 characters is refused by the existing load gate.
  - **Outside the listed files, needed for the plan's save tests:** `admin/flows.rs` (`inputs` added to
    `KNOWN_KEYS`, else every save with inputs warned "will be dropped on save"; `check_flow` now adds
    `FlowDef::warnings()`, which no caller showed) and a test in `admin/mod.rs` (where the settings tests live).
  - Tests (5): `/api/try/turn` returns a form for a waiting flow with inputs and takes its answer (both details
    filled, `offered` and `answered` steps); four malformed answers are `400`s; a flow with `inputs` round-trips
    through a save with the WhatsApp warning shown and no "dropped" warning; an input for an undeclared role and a
    choice with no options are `422`s with the validator's message, nothing written; the Bot tab saves
    `chat.elements` and a Czech label, and refuses a 21-character label leaving the file as it was.
  - **Live check** (`target/ce4-live`, not committed; screenshots `roles-0/1.png`, `a1`-`a5`, `b1`-`b9`): `ns-app
    admin` from this branch, company `acme` with the four samples seeded and `triage` at rest, emitter
    `openai/gpt-5.6-luna` on OpenRouter, Jev on the same key; headless Chrome over CDP at 1400 px.
    - `returns` got its inputs **through the editor** (order number text, email email, reason a choice of Damaged,
      Wrong item, Arrived late, Something else) and saved as v2: no "dropped" warning, `inputs` in `2.json`.
    - **Form path (conversation B), all as designed:** the return request switched to `returns` and showed the
      three-field form; a side question ("Do I need to keep the original packaging?") stayed on `returns` and the
      form stayed live; the form sent with `jana.novakova@example` (the browser accepts it, `Input::check` does not)
      stored order number and reason, not the email, and the reply asked for a valid email under a new one-field
      form; the fixed email filled it, `request_return` was staged with Confirm / Cancel, Confirm ran it and the
      edge handed off to `arrange_pickup`. `forget_all` with Cancel ("No stored information has been deleted"), then
      again with Confirm ("forgot 3 facts"). No console errors.
    - **Continue / Not now (conversation A), mechanically right, reads badly.** "Where do I find my order number?"
      went to `order_status` (Jev 0.82), pausing `returns` with Continue / Not now; Continue resumed `returns`, and
      since `order_status` was waiting too it became the pause, so the same reply offered Continue / Not now for
      `order_status` and the model wrote "Would you like to continue checking your order status?". Not now kept
      `returns` on, but the model, reading only "Not now", answered "When you're ready to continue with the return,
      just let me know."
  - **Found, for the owner (none fixed here; each is an engine or design change outside CE-4):**
    1. *A waiting flow's form can be left with nothing live on the page.* The page greys an element once a later
       reply carries any element; the server keeps a `Details` offer answerable and, by C-D8, does not show it
       again while its missing roles are unchanged. In conversation A, after the two Continue / Not now pairs,
       `returns` waited for the same three details with its only form greyed out, and the next reply asked for the
       email in text only. Options: show the `Details` offer again when another element was shown since it
       (engine, a change to C-D8), or let the page keep a form live after a choice element (the page cannot tell
       purposes; it would also keep stale forms live).
    2. *Continue while another flow waits swaps the pause and nudges at once*, so one press yields a second
       Continue / Not now for the other flow and a reply about it, not about the flow the customer chose. Option:
       no resume offer on the turn a Continue answered.
    3. *A press says only its label.* "Not now" and "Confirm" reach the model as bare words: it misread which flow
       "Not now" referred to, and after Confirm on `forget_all` it answered in Czech to an English conversation.
       Option: the readable form of a press names what it answers (e.g. "Not now (order status)"), or the turn's
       note says what was pressed.
    4. *Text and form, as the Risks foresaw*: on a form turn the model asks for one detail ("What email address
       did you use for the order?") under a three-field form. Readable, not wrong; a note line on form turns
       ("a form for X, Y, Z is shown") would align them.
    `[chat] elements` stays off in production (C-D10) until the owner decides on these.
  - `node scripts/verify.mjs`: all steps passed in 71s (fmt, check-deps, lint-debt 13 of 13, node checks of
    `flows.js` and `settings.js`, clippy, tests 1684 passed, 0 failed, 8 ignored, cargo-deny ok).
- **4 Dec, CE-4 live check, second pass** (same setup, a new admin run; screenshots `bot-tab.png`, `roles-2.png`,
  `c3`, `c4`, `d3`, `d4`). The first pass had not run the plan's "second conversation with Not now" on a flow's own
  resume offer, and finding 1 rested on the design rather than on what was seen.
  - **Not now (conversation C):** return request, then "Where do I find my order number?" (`order_status`, Jev
    0.75), Continue / Not now for `returns`; Not now: the step reads "order_status: answered: Not now" with no Jev
    probabilities, `order_status` stays on, and the model read it right ("No problem. We can continue whenever
    you're ready."). So finding 3's misread is when the label points at a flow other than the one the text just
    asked about. No second offer for `returns`. But the next message, a general question, went to `triage`
    (general 1.00), interrupting `order_status`, which was waiting for its own details: its Continue / Not now came
    under a reply that asked "Would you like to continue with your return?", so buttons for one flow under text
    about another (adds to finding 2: a side question that Jev sends to a flow with required details leaves that
    flow waiting, and its pause cascades).
  - **Finding 1 checked (conversation D):** after return request, side question and Continue (the swap and the
    `order_status` nudge, as in A), the greyed `returns` form was re-enabled from the console and sent: the steps
    show "answered 1-1 email, order_number, reason" and all three remembered. So the server does keep the `Details`
    offer answerable across the pause and the resume, and the page greys a form that is still live.
  - The Bot tab's "Buttons and forms" section draws with the switch and the six labels and their help; the roles
    form after the option-field width change shows `wrong_item` whole. No console errors.
- **4 Dec, finding 1 fixed: a waiting flow's form is shown again after another element** (owner: "Fix 1: hidden
  form", the engine option). `details_due` (`turn/run.rs`) now counts a flow's latest `Details` offer as already
  shown only while it is the element shown last (in the latest `Offered` of the log); once any other element was
  shown since (Confirm / Cancel, Continue / Not now, another flow's form), the same form comes again under a new id,
  and the old one is replaced (answering it is text). Still never twice in a row for the same set. C-D8 amended.
  Still a pure function of the log, so replay reproduces it; a test-chat session recorded before this change that
  went through another element and back would diverge on `Offered` on replay. Production's switch was off, so no
  production log has one.
  - Test (`chat_elements.rs`, 1): form 1-1, then a staged `forget_all` offers Confirm / Cancel, Cancel shows the
    form again as 3-1, a quiet turn after shows nothing, an answer to 1-1 is text, and the session replays with no
    divergence. The existing "nothing changed, nothing offered again" test passes unchanged.
  - Live check (as conversation A, a new admin run on this build, luna and Jev): return request, "Where do I find my
    order number?" (`order_status`, 0.78), Continue (the swapped `order_status` nudge, finding 2, unchanged), Not
    now: the reply now carries the `returns` form again as 4-1, live on the page; filled, it stored all three details
    ("answered 4-1 email, order_number, reason"). Screenshots `target/ce4-live/fix1-4.png`, `fix1-5.png`.
  - `node scripts/verify.mjs`: the first run failed one test outside this change,
    `recall_eval::tests::a_working_encoder_gives_a_clean_hybrid_arm` (`OverBudget` on a time budget while two other
    cargo builds loaded the machine, as on 4 Dec in CE-3); a full `cargo test --workspace` straight after passed it
    (1685 passed, 0 failed, 8 ignored) and the second verify run passed every step in 42s.
- 2026-12-07. **CE-4b built** (owner: "Approve as recommended", C-D12 to C-D16). Three commits on `ce4b`, each
  with `node scripts/verify.mjs` green (last: 1718 passed, 0 failed):
  - `4abef6b` finding 2: `Meaning::resumes_a_paused_flow` (Continue, or a form answered for a paused flow, C-D12);
    `pause_nudge` offers nothing on such a turn. Approved edit: `continue_while_another_flow_waits_swaps_the_pause`
    now expects no elements. New: `continue_while_another_waits_shows_the_resumed_flows_form_and_no_second_pair`,
    `a_form_answered_for_a_paused_flow_while_another_waits_offers_nothing_back`. Without the fix all three fail
    (checked by stashing the source change).
  - `0a4acfb` finding 3: a press is recorded as `named(label, what)`, the flow for Continue / Not now and the staged
    action for Confirm / Cancel, `_` as a space (C-D13). Approved edits: the five C-D15 tests. New:
    `a_press_is_recorded_with_the_flow_or_action_it_answers` (Czech labels), unit `a_press_without_an_id_is_the_bare_label`.
    Nothing outside the engine matches a recorded press against a bare label (grep of engine, evolution, app).
  - `d39267e` finding 4: `elements::form_line` and `Engine::form_due` add one note line on a form turn: "Under this
    reply the customer is asked for these together: <labels>. In this reply ask for them together in one short
    sentence, not one at a time." (C-D14). No assertion changed; four new tests.
  - Not run: the live check (CE-4b-4). Its setup (admin test chat with `returns` inputs added in the editor) lived in
    the `tenants/` company deleted 7 Dec on the owner's word, and the admin's company pages are what S5 replaces.
    Production's switch stays off (C-D10). Old test-chat sessions diverge on replay (`Offered`, and `UserSaid` for
    every recorded press); no production log is affected.
