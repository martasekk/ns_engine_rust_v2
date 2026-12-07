# Flows in ns-engine v2 — spec

Brings the flow editor of the old flow engine (`C:\Users\Acemagic\repos\ns_engine_rust`, "v1") into v2,
keeping v2's structure. A flow is a script that narrows which registered tools the emitter is offered and
tells it which details it still has to collect. Written 2026-11-23 by the lead; implemented by Haiku agents
one chunk at a time (log: `docs/haiku-trial-log.md`).

## Decisions

- **Format.** v1's flow JSON, unchanged, so every v1 flow file loads and the v1 editor works on it. Same
  field names, same serde attributes. Fields v2 does not act on yet (`fast_path`, `templates`,
  `reply_template`, `follow_up_ms`, an action's `reads`/`writes`/`args`/`write_scope`) are kept, validated
  where v1 validated them, and reported as warnings at save time ("stored, not run by v2 yet").
- **Where flows live.** Files, like the rest of v2's library (`personas/`, `modules/`):
  `flows/<id>/<version>.json` under the config root. Every save is a new version file; a save must bump
  the version (v1's rule); deleting the highest version is the rollback; the last version cannot be deleted.
- **Which flow a bot runs.** `[library] flow = "<id>"` in `config.toml`, or `flow = "<id>"` in the bot's
  `[[bots]]` entry, resolved like `[library] persona`: the highest version is loaded and validated at startup.
  A listed bot's flow is looked for in its own folder, `bots/<bot>/flows/<id>/<version>.json`, first, then in
  the shared `flows/<id>/` (since S5c, `docs/plans/2026-12-07-single-company-s5.md`). One in the bot's folder
  that does not load or validate stops startup with the bot named; the shared one of that name does not stand
  in. A missing or invalid flow stops startup with the bot named. A switched-off (`disabled`) flow is never run,
  even when it is the one named: the bot starts on no flow. Flows in a bot's folder that it does not name are
  not run and never stop startup. With no `[[bots]]`, the one bot `local` reads the shared library only.
  Restart to pick up an edit, as for personas.
- **A bot's own flows** are edited from the Flows tab with the bot chosen (`?bot=<id>`, since S5d). The
  folders FS-1 kept outside `bots/` are read by nothing. The editor marks the bot's default flow and offers "make
  default"; the first flow saved into a bot's empty folder becomes its default unless it is switched off
  (since S5o).
- **Description, disabled, and the general bot** (FS-3). A flow may carry `description` (what it handles, in a
  sentence) and `disabled` (kept, not run). Both are left out of the file when empty or false, so v1 files
  round-trip unchanged. A disabled flow does not count towards the one-flow limit. In the engine,
  `EngineConfig::flows` holds a set (`FlowSet`): a set of one behaves as `EngineConfig::flow`; with more than
  one and none on, the bot is general: its first guidance line lists what each flow handles, and it is
  offered no registered tool that only a flow names. `FlowSet::decide` is the switching rule FS-5 will run. A decision is recorded as `EventKind::FlowDecided { on, why, probabilities }`; the flow on is the `on` of the last one (`SessionState::active_flow`). The classifier is the `TurnClassifier` port; `nsllm::decide::JevClient` calls Jev on OpenRouter's Decisions API. With `EngineConfig::flow_classifier` set and two or more flows, each turn asks it first, records the decision, and runs the flow on (FS-5); `min_confidence` defaults to 0.7. Production sets neither yet (D4). The flow editor's test chat does: in a bot's editor it runs the bot's whole set with Jev (`OPENROUTER_API_KEY`), and shows each turn's decision.
- **What a flow does in a turn** (engine). Before the loop, once per turn, the engine reads the fact keys
  in the turn's scope (`memory.facts(&scope, "")`). A role is *filled* when the fact key its slot names
  exists. Then:
  - registered tools are offered only if some flow action whose guard holds has `component == tool name`;
    a tool the flow does not name is not offered. Engine-owned actions (ask_clarification, remember_fact,
    recall, …) are never narrowed by a flow.
  - if required roles are missing, one guidance line goes first in the emitter's guidance, naming each
    missing role and the fact key to remember it under.
  - `IntentIs` never holds in v2 (v2 has no intent classifier); a flow using it gets a save-time warning.
  - Asked again after each `remember_fact`, `forget_fact` or `forget_all` in the turn, so a detail stored
    mid-turn unlocks its action on the next iteration. The offer is replaced only when it changed. A
    registered tool the flow hides is refused as illegal but not denied for the turn, so it can still be
    offered once unlocked. Store error before the loop: fail open (no narrowing, no note), same rule as
    the existing store questions; store error mid-turn: the offer already shown stays.
- **Edges and the rest node** (since 2 Dec 2026, `docs/plans/2026-12-02-flow-handoffs.md`). A bot's flows
  form a graph. An action may list edges, `then: [{on, when, to, forget}]`, left out of the file when empty:
  - after the action's tool returns, the first edge whose `on` matches (`done`, the default: no error;
    `refused`: the error kind `nscore::REFUSED`) and whose optional `when` holds names the flow that comes next
    (`FlowDef::edge_after`);
  - `when` is a guard over the stored details: `roles_filled`, `role_missing`, or `role_is` (a detail's value is
    one of a list: text trimmed and lowercased, numbers and booleans by their JSON text). `role_is` is for edges
    only: `validate` refuses it in an action's own `when`, and `guard_holds` never holds it;
  - `to` is another flow, including an earlier one (cycles are allowed), or `rest`; an edge to its own flow is
    refused; `forget` lists the target's roles to clear on the way (not allowed with `rest`);
  - the rest node is the general bot, or the flow a bot names (`FlowSet::with_rest`). With one, `decide` puts
    it on wherever no flow would be on, the classifier's `general` (or an answer naming the rest flow) means it,
    and it is left out of the capabilities line. `general`, `closing` and `rest` are reserved flow ids;
  - an edge to a flow the set does not hold, a `forget` role the target lacks, a rest flow the set does not hold,
    and the rest flow handing off to `rest` are warnings (`FlowSet::warnings`), not errors. Such an edge still
    wins when it is the first to match: nothing switches, and the edges after it are not tried. A forget of a
    role the target lacks is skipped.
  The engine fires edges and rests on a rest flow only for a set of two or more flows (FH-2); production runs
  one flow, so it is unchanged.
- **Pause** (since 3 Dec 2026, `docs/plans/2026-12-02-flow-closing.md`). `decide` no longer keeps a flow that
  waits for a detail:
  - a confident `general` or another flow leaves it, recorded `interrupted`; the engine pauses the flow left
    (`nscore::flow::Pause`, one at a time) for `PAUSE_TURNS` = 3 turns. The note of whatever is on asks, as one
    yes-or-no question, whether to continue it: on the turn that paused it, and once more on the turn the paused
    flow gets the last detail it needs; never on other turns. Naming the paused flow, or a "yes" to that question,
    brings it back, with its details;
  - the rest flow is never interrupted, and an edge (`handed_off`) pauses nothing;
  - the classifier has a third kind of option, `closing` (the customer ends the conversation or drops what they
    were doing): it leads to the rest node like `general`, recorded `ended`, and pauses nothing. `closing` is a
    reserved flow id too;
  - `kept_waiting` now means only a confirmation the flow asked for, answered on the next turn.
  - with `[chat] elements` on (`docs/plans/2026-12-03-chat-elements.md`, CE-2b), the turn that asks whether to go
    back also carries continue / not now buttons. A press, or the option's number typed on its own, is decided in
    code with nothing asked, recorded `answered`: continue puts the paused flow back on (a flow on that still waits
    is `interrupted` instead and becomes the new pause); not now leaves what is on, and the pause runs out. Since CE-4b (7 Dec): a turn whose answer put a paused flow
    back on (continue, or a form answered for it) offers nothing back, even when the flow it left is waiting; a
    press reaches the model as its label and what it answers ("Not now (order status)", "Confirm (forget all)"); and
    a turn that shows a form tells the model which details the customer is asked for together.
- **Inputs** (since 4 Dec 2026, `docs/plans/2026-12-03-chat-elements.md`, CE-1). A flow may carry `inputs`, what
  kind of value a detail takes, by role; left out of the file when empty, so v1 files round-trip unchanged:
  `"inputs": {"email": {"label": "Email", "input": {"type": "email"}}, "reason": {"label": "Reason", "input":
  {"type": "choice", "options": [{"id": "damaged", "label": "Damaged"}]}}}`. The input types are `text`, `email`,
  `date` (`YYYY-MM-DD`), `number` and `choice`; `nscore::chat::Input::check` says what each accepts. `validate`
  refuses an input on a role the flow does not declare, and a choice with no options, more than 10, or duplicate or
  ill-formed ids (1 to 64 of `A-Z a-z 0-9 _ . -`). `FlowDef::warnings` says where WhatsApp would fall back to
  numbered text (a label over 20 characters with 3 options or fewer, over 24 with 4 to 10) and where a `role_is`
  edge names a value a choice does not offer. Read from CE-2 on, while `[chat] elements` is on: a role
  with an input is asked for in a form field, or as buttons or a list when it is the one missing choice. From CE-2c
  (4 Dec): the form or choice goes under the reply when the flow on starts waiting, and again only when the details
  it waits for change; it stays answerable after a side question (answering it then puts its paused flow back on,
  recorded `answered`, as continue does). The engine writes what the customer gave itself, as `remember_fact`
  calls grounded in the composed message (`Order number: ZR-1001, Email: …`; a choice id is a `choice` transform
  of its label), at full confidence; a value its input refuses is not written and the note asks for it again. A value
  the model stores for such a role is checked the same way (a choice label becomes its id).
- **Editor.** v1's `admin_ui.html` (working-tree copy, which has the `[hidden]` fix) becomes
  `app/src/admin/flows.html`, served at `GET /flows` by `ns-app admin`, with v1's six endpoints under
  `/api/flows…` and v2's per-run token. The settings page gets a "Flows" link that carries the token.

## Types (crate `nscore`, file `crates/core/src/flow.rs`)

```rust
#[serde(tag = "when", content = "value", rename_all = "snake_case")]
pub enum Guard { Always, Never, RolesFilled(Vec<String>), RoleMissing(String), IntentIs(String),
                 RoleIs { role: String, any_of: Vec<String> } }
#[serde(rename_all = "snake_case")]
pub enum WriteScope { Turn, Flow, Conversation, User }
pub struct ActionDecl { name: String, component: String, reads: Vec<String>, writes: Vec<String>,
                        write_scope: WriteScope, args: BTreeMap<String, String>, when: Guard,
                        #[serde(default, skip_serializing_if = "Vec::is_empty")] then: Vec<Handoff> }
pub enum EdgeOn { Done /* default */, Refused }
pub struct Handoff { on: EdgeOn, when: Option<Guard>, to: String, forget: Vec<String> } // defaults left out
pub struct FastPathRule { match_on: Option<String>, pattern: Option<String>,
                          sets: BTreeMap<String, serde_json::Value>, reply_template: String }
pub struct FlowDef { id: String, version: u32, roles: BTreeMap<String, String>, required_roles: Vec<String>,
                     actions: Vec<ActionDecl>, fast_path: Vec<FastPathRule>, reply_template: Option<String>,
                     #[serde(default)] templates: BTreeMap<String, String>,
                     #[serde(default)] follow_up_ms: Option<i64> }
pub struct FlowOffer { pub tools: BTreeSet<String>, pub missing: Vec<String> }
```
All derive `Clone, PartialEq, Eq, Debug, Serialize, Deserialize` (FlowOffer: `Clone, PartialEq, Eq, Debug,
Default`), all fields `pub`. Role and slot names are plain `String`s (v1 used `#[serde(transparent)]`
newtypes, so the JSON is identical).

## Endpoints (`ns-app admin`, all but the page need `Authorization: Bearer <token>`)

| method | path | body | 200 response | errors |
|---|---|---|---|---|
| GET | `/flows` | – | the editor page (no auth, like `/`) | |
| GET | `/api/flows` | – | `{"flows":[{"id","latest_version"}]}` sorted by id | |
| GET | `/api/flows/<id>` (`?version=N` optional) | – | the flow JSON | 404 `{"error"}` |
| GET | `/api/flows/<id>/versions` | – | `{"versions":[1,2,…]}` ascending; `[]` for unknown | |
| POST | `/api/flows/<id>` | flow JSON | `{"saved":{"id","version"},"warnings":[…],"note":"…"}` | 422 `{"errors","warnings"}` invalid or id mismatch; 409 `{"error","latest_version"}` no bump |
| DELETE | `/api/flows/<id>/versions/<N>` | – | `{"deleted":{"id","version"},"latest_version":M}` | 404 unknown; 409 last version |
| POST | `/api/validate-flow` | flow JSON | `{"ok","errors","warnings"}` | |

`<id>` must pass `valid_library_name` (bots.rs); otherwise 400. (Validate is not under `/api/flows/` so
that no flow id is reserved.)

Every `/api/flows…` and `/api/try/…` endpoint takes an optional `?bot=<id>` (since S5d): the flows are then
that bot's own (`bots/<id>/flows/`, read before the shared library when the bot names a flow), and the test
chat answers with that bot's model (`config.toml` with the bot's `model`) and its rest flow. An id that is not
a usable name is 400; one no `[[bots]]` entry lists is 404, `local` included when there are none. `?company=`,
from a page loaded before S5, is 400. Saving a bot's flow that has a shared namesake says the bot's one now
stands in for it. The page reads the same parameter from its own address (`/flows?bot=<id>`).

## Chunks

| # | what | files |
|---|---|---|
| 1 | flow types + serde + v1 fixture round-trip | `crates/core/src/flow.rs`, `crates/core/src/lib.rs`, `crates/core/tests/flow.rs`, fixtures |
| 2 | `validate`, `guard_holds`, `offer`, `note` | `crates/core/src/flow.rs`, `crates/core/tests/flow.rs` |
| 3 | engine: `EngineConfig.flow`, narrowing, note | `crates/engine/src/turn/{config,run,legal,prompt}.rs`, `crates/engine/tests/flow.rs`, every `EngineConfig {` literal |
| 4 | flow files on disk | `app/src/flowlib.rs`, `app/src/main.rs` (mod line) |
| 5 | `[library] flow` → startup → engine | `app/src/config.rs`, `app/src/bots.rs`, `app/src/factory.rs` |
| 6 | `check_flow` save-time report | `app/src/admin/flows.rs` |
| 7 | endpoints + routes | `app/src/admin/flows.rs`, `app/src/admin/mod.rs` |
| 8 | editor page + link | `app/src/admin/flows.html`, `app/src/admin/page.html`, `app/src/admin/mod.rs` |

## Rules for every chunk

History: these were the rules while the `flows` branch was built; it was merged into main (`cbdc0ae`). Since 30 Nov
2026 the workspace is formatted, `docs/flows-gate.sh` is gone, and the gate is `node scripts/verify.mjs` (see
`CLAUDE.md`).

- Work only in `C:\Users\Acemagic\ns_engine_rust_v2-flows` (branch `flows`). Touch only the files the brief names.
- **Never run `cargo fmt`** (write mode): 13 files are unformatted at the branch point and must stay as they are.
  Format a file you created with `rustfmt --edition 2021 <file>`; in an existing file, format your own lines by hand.
- Build with `--target-dir C:/Users/Acemagic/cargo-targets/flows -j 8`.
- Gate (then): `bash docs/flows-gate.sh "<-p crate …>" <cargo test args>`, judging only the files the branch
  changed. Do not commit; the lead commits. (Generalised as `docs/gate.sh` on branch `flow-editor-fixes`; both
  were replaced on 30 Nov 2026 by `node scripts/verify.mjs`.)
- Never run `rustfmt` on a `lib.rs`, `main.rs` or `mod.rs`: it follows `mod` lines into the unformatted files.
