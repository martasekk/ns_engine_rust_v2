# S5 spec: the admin edits one company and its bots; `tenants/` and the overlay loader go; no tenant left anywhere

State: **Revised twice on 7 Dec: to the owner's answers, then to the second Fable review (approve with changes,
applied) and the owner's "remove all tenant lines"; b, c and the test delta answered the same day (end of
section 0). Approved by the owner 7 Dec; built the same day (S5a-S5s, see the parent plan's section 8 for each commit and its deviations), not merged.** Earlier: drafted 7 Dec, reviewed by Fable 7 Dec (approve with changes, applied). Base: branch `s5-owner-answers` at 85966c5 (main c242eaf plus one
docs commit). Line numbers are on that HEAD; `crates/engine` and `recall_eval.rs` were re-read after CE-4b and
RQ-6(b). The S3 and S4 specs are in `docs/plans/archive/`. Read-only research: nothing was compiled or run.
Package: `ns-app` (Rust, plus `app/src/admin/ui/*.js` and `index.html`). S5s alone touches `crates/`: comments,
test names, test locals and one test input. No public item of a library crate changes.

## 0. The owner's answers (7 Dec) and what each means here
1. **"remove tenants altogether, its not used anymore".** Nothing looks for a `tenants/` folder: not serve, the
   terminal, `token`, `evolve`, `eval-recall --live`, nor the admin. `refuse_legacy_tenants`, `LegacyTenants` and
   `TENANT_DIR` are deleted. No banner. A leftover folder is ignored.
2. **"per bot model".** A new `[[bots]]` key, `model`. **Config-schema change, approved.** Design in section 4.
3. **"also remove them and rename".** The page adds, edits, renames and removes bots. Design in section 4.
   **Rename changes only the name (7 Dec, answer b):** a bot gets a display `name`; its `id` is fixed once added.
4. **"i guess, one flow should be default though".** A bot's `flow = "x"` is looked up in `bots/<id>/flows/x/`
   first, then in the shared `flows/x/`. That flow is the bot's **default flow**: the one serve runs. The Flows
   tab marks it and can change it. Folder contents never stop startup. `bots/<id>/flows/` is a new on-disk layout.
5. **"yes, remove all company mentions".** Taken literally (review 2, should-fix 4): in `app/`, every
   user-facing word, identifier, comment and test name says bot. What every bot shares is "shared" or
   "config.toml's", never "the company's". Acceptance is a grep: `grep -rni compan app/` prints only (a) the refusals of pre-S5 inputs and their tests, (b) the tests asserting the word is gone, (c) the sample shop's key from `components-std`, (d) `fixtures/recall_questions.toml`. No page text, identifier or message says company for what is a bot (amended 7 Dec after the branch review, Fable's classification of the 32 remaining lines; owner: "review these points with fable, then merge").
   **"remove all tenant lines" (7 Dec):** that includes `crates/` (77 lines) and `CLAUDE.md`'s "multi-tenant",
   in a separate last commit, S5s. Acceptance: `grep -rni tenant app/ crates/ CLAUDE.md README.md docs/ \
   config.example.toml`, with `docs/plans/` left out because it is the record, prints nothing.
6. **Group routes dropped.** `[groups]` stays a config key that nothing reads.
7. **The Keys tab loses "shared between companies".**
8. **Five tabs stay**; the bot list moves to the Bot tab.
9. **"the alternative".** Test-chat sessions are `{bot}/try/{chat}`; one chat id's bots share one store; the scope
   is serve's `fact_scope`.
10. **Forgetting stays shared across bots;** S5 corrects the docs (section 3).
11. **Renames:** `tenant.rs` → `bots.rs`, `TenantError` → `BotError`, `tenant` fields → `bot`. `TENANT_DIR` is
    deleted, not renamed.
12. **No public item in a library crate, no trait, crate or dependency.** `toml_edit` 0.22.27 is already there.
13. **"okay".** The 37 deletions and 15 edits of the reviewed draft are approved. The delta from answers 1-5, 9
    and 11 and from review 2 is in section 5 under "Delta", by name, and **needs the owner's yes** (parent plan
    §6).

**Choices settled without a question (review 2):**
- a. **The bot key is `model`**, `"model-id"` or `"provider:model-id"`, as `[llm.emitter] model` takes. Follows
  from answer 2 once the store, the recall encoder and the judge stay on config.toml's `[llm]` (section 4).
- d. **The test chat's chat id is kept in `sessionStorage`.** Follows from answer 9: a bot switch reloads the page,
  and today `flows.js:2503` makes a new chat id on every load.
- e. **Answered 7 Dec: "remove all tenant lines".** S5s.

**The owner's answers to the last questions (7 Dec):**
- b. **"i want renaming to only change the name"**, then "yes" to the proposal: `[[bots]]` gains `name`, a label
  for the admin page (blank shows the id). Rename edits `name` only: no file moves, conversations and tokens keep
  working. The `id` is chosen when the bot is added and never changes; a request to change it is refused with the
  reason. **Config-schema change, approved.** Remove as proposed: the files and conversations stay on disk, and
  adding the id again picks them up.
- c. **"yes, i take your recommended".** Only the first flow saved into an empty bot folder becomes the default;
  otherwise the page warns and offers "Make default". A switched-off flow is never run, even when a bot names it,
  and is never made the default by itself; the page warns.
- **The test delta: "yes".** 38 deletions, 19 edits (section 5).

## 1. Where the plan is wrong against the code
- **"About -300 (not measured)".** Measured: about 2,100 lines go. Estimated: about 1,500 come in (bot editing,
  name and remove about 250, new tests about 550, JS about 230). Expect about **-1,000 net**.
- **"The company list becomes a bot list"** understates it. The company pages are a second configuration system:
  overlay files, a store and key per company, shared-key detection, own flow folders. What S5 keeps already
  exists: with no `tenants/`, every field saves to `config.toml` (`admin/mod.rs:731-735`). S5 makes that the only
  mode, then adds `[[bots]]` editing, which does not exist: `document::set` (`document.rs:77`) only walks tables.
- **§4 "its flows folder".** No bot has one. `load_bots` reads only the shared `flows/<id>/`
  (`tenant.rs:670-697`); own folders exist under `tenants/<id>/flows/` and only the admin reads them.
- **Shared forgetting, as the S4 review and `connecting-clients.md:92-94` state it.** Under serve no hand-off
  fires: `hand_off` returns at `run.rs:1222` unless `cfg.flows` holds two or more flows, and serve sets
  `flows: None` (`factory.rs:651`). The text also misses `forget_all` (`builtins.rs:617`).
- **S4a's note "usage strings in `clients.rs` and `cli.rs` still say tenant".** `cli.rs` has no such string.
  `clients.rs` has one message (`:68`). The rest is comments and test names (counts in section 4).
- **§6 "admin company-endpoint tests not yet inventoried".** Inventoried in section 5.
- **One review point not taken as written (7 Dec review, must-fix 1):** refusing a flow save for a bot whose
  entry sets `flow`. A folder cannot stop startup, so there is nothing to refuse; the save note says the bot's
  own flow now stands in for the shared one.

## 2. What the admin reads and writes today
- **Reads:** `config.toml`; `tenants/*.toml` (`company_ids`, `mod.rs:706-719`; `survey`, `:582-672`, which runs
  `tenant::load_one` per company); `tenants/<id>/flows/` (`flow_root`, `:244-264`); `personas/`, `modules/`,
  `flows/`; `.env`.
- **Writes:** `config.toml` (`save_settings` without a company); `tenants/<id>.toml` (`save_settings` with one,
  `add_company` `:795-837`, `save_group` `:539-577`); `tenants/<id>/flows/` and `flows/`; the library; `.env`.
- **Size (measured):** `admin/*.rs` 8,724 lines; `ui/` 4,380. Lines naming a company: `mod.rs` 235, `schema.rs`
  118, `settings.js` 83, `try_chat.rs` 74, `flows.js` 72, `secrets.rs` 43, `flows.rs` 29, `index.html` 26.

## 3. Forgetting across bots (answer 10)
Facts are scoped by customer (`{channel}/{subject}`), so a forget in one bot is a forget for all. Three paths:

| Path | Where | What it removes | Reachable under serve |
|---|---|---|---|
| the model's `forget_fact` | `builtins.rs:518-592` | one key, soft-deleted | yes |
| `forget_all`, after the customer confirms | `builtins.rs:593-620` | every fact row of the customer | yes |
| a hand-off edge's `forget` roles | `run.rs:1236-1283` | the target flow's role keys | no: needs a flow set of two or more |

- **Kept and documented (S5r).** `connecting-clients.md` says: `forget_all` hard-deletes the customer's facts for
  every bot (`DELETE FROM facts WHERE scope`, `memory-sqlite/src/lib.rs:1727`), while each bot's event log keeps
  the values it was told (per the review; the log rows were not re-read); hand-offs do not run under serve yet.
  A comment at `factory.rs:648` says that turning `flows` on makes hand-off forgets shared.
- **Coupling:** D4 was answered yes on main (hosted Jev may classify customer text), so the step that gives serve
  flow sets is no longer blocked. That step, not S5, must decide whether a hand-off forgets only what this bot's
  session set (engine only, about 30 lines, no public item; unverified whether `log.events()` is the whole log).

## 4. Design by area
**`tenants/` is not looked for (S5a, S5h).** `refuse_legacy_tenants` (`tenant.rs:507-518`) and its two callers
(`main.rs:94-100`, `recall_eval.rs:2708`) go first. `TENANT_DIR` goes in S5h with the admin's last use of it.

**Per-bot model (S5b; config-schema change).**
- `BotSection` (`config.rs:102`) gains `pub model: Option<String>`. Blank is no model, as `persona_text`.
- `tenant::apply_bot_model(&mut LlmConfig, &str)` sets `emitter.model`. When the value has a provider prefix
  (`nsllm::provider::split_model`) that names another provider than config.toml's, it also clears the emitter's
  `base_url`, `api_key_env` and four shape fields (`reasoning`, `max_tokens`, `sampling`, `thinking`), as
  `apply_overrides` does when it switches provider (`config.rs:1384-1395`). The prefix then picks the endpoint
  and the key variable (`LlmConfig::role`, `config.rs:1419`, ranks a role's own fields above the prefix).
  `load_bots` calls it per bot. `build_engine` resolves turn roles from the bot's own `AppConfig`
  (`factory.rs:856`).
- **What stays on config.toml's `[llm]` (review 2, must-fix 1).** `BotConfig` keeps `shared_llm: LlmConfig`, the
  `[llm]` before the bot's model (after `NS_MODEL`/`NS_PROVIDER`). Two services read it, not the bot's:
  - the store and the hosted recall encoder: `serve.rs:133` opens the one store from `set[0].app`, and
    `models.rs:180-186` takes the encoder's endpoint and key from that config's emitter. Serve passes a copy of
    `set[0].app` with `llm = shared_llm`, so a first bot on `mistral:` does not send every bot's embeddings to
    Mistral, and reordering bots changes nothing. The terminal, `evolve` and `eval-recall` do the same wherever
    they open the store from a bot's config (grep `models::store`).
  - the judge: `factory.rs:998-1012` runs `[models] judge_model` on the bot's emitter. It takes the emitter
    target, key and transport from `shared_llm` instead. Read `factory.rs:960-1012` before editing: if the
    judge's throttle or usage sink cannot be split from the bot's without a new type, stop and ask.
- **Summarizer:** it inherits the emitter's model when `[llm.summarizer] model` is unset (`config.rs:1422-1426`),
  so it follows the bot's model then, and stays the company's when config names one.
- **Keys:** no per-bot key variable. A prefixed model reads its provider's preset variable; an unprefixed one
  reads the company's. The Keys tab lists it under `bots.<id>.model` (S5j).
- **Env:** `NS_MODEL` and `NS_PROVIDER` still override every bot (`main.rs:127-129`, `serve.rs:68-70`).
- Reasoning, sampling and token-cap settings of `[llm.emitter]` stay config.toml's for a bot that keeps its
  provider, and are cleared for one that switches.
  `// shortcut: a bot's model keeps config.toml's emitter shape; upgrade when two bots need different shapes.`

**A bot's flow lookup and its default flow (S5c, S5o).**
- `BOT_DIR = "bots"`; `bot_flow_root(root, id)` is `root/bots/<id>`. Ids are checked before any join.
- `resolve_library` (`tenant.rs:590`) takes `own: Option<&Path>` and loads a named flow from `own` first. One that
  is there and does not load or validate is refused naming the bot; one that is not there falls back to `root`.
- **Default flow.** The flow a bot's `flow` names, else `[library] flow`. One or none; serve runs it on every turn.
  - `GET /api/flows?bot=` also returns `default`. The editor marks it and offers "Make default" on the others,
    which posts `{bot, values: {flow}}` to `/api/settings`.
  - Saving a flow for a bot that has no default (own or inherited) writes `flow` in the same request, under the
    save lock and through `would_start`; the reply says so. If that write is refused, the flow is still saved
    and the reply says why it is not the default.
  - A bot with flows in its folder and no default (hand-made folders, "Load samples", a cleared key) gets a
    warning on the flow list and on its row: "N flows and no default: ns-app runs none of them". Not refused.
  - A default that names no flow in either place is refused by `load_bots`, as `[library] flow` is today. That
    is the config key stopping startup, not the folder.
  - **A switched-off flow (review 2, should-fix 6).** Today `resolve_library` runs a named flow whatever its
    `disabled` says (`tenant.rs:670-697`; only `FlowSet::new` skips, `crates/core/src/flow.rs:351`), and S5d
    deletes the only test of it (`tenant.rs:1140`). From S5c: a bot whose default is switched off runs no flow,
    and starts. The flow list and the bot's row warn ("its default is switched off: ns-app runs no flow"). The
    first-save rule never makes a switched-off flow the default. The owner's answer c.

**Flows tab and test chat (S5d, S5e, S5f).**
- `flow_root` reads `?bot=`: 400 for `?company=`, a bad id, or a `config.toml` that does not parse; 404 when
  `[[bots]]` does not list the id. The "now runs N flows" warning (`flows.rs:186-203`) goes.
- The test chat's model is the bot's: `model_config(root, bot)` parses `config.toml` and applies the bot's
  `model` without resolving its library. `rest_flow(root, bot)` is the bot's, else `[library] rest_flow`.
- The shell's picker lists "Shared library" and every bot and selects nothing by itself.
- **Sessions (answer 9).** `session_of(bot, chat)` is `{bot}/try/{chat}`; the shared-library editor uses `local`.
  `scope_of` is `factory::fact_scope` (made `pub(crate)`), so every bot of one chat reads scope `try/{chat}`. The
  store is already one per chat id (`Chats::chat`, `try_chat.rs:153-177`); each bot keeps its own log and flow
  state, because events are per session. Reset drops the chat for all its bots (`:933-937`).

**Safe writes (S5g).** `document::write` (`document.rs:197-203`) stops removing `config.toml` before the rename
(a kill in between leaves no config, and `main.rs:34` reads a missing file as empty). `Admin` gets
`saving: std::sync::Mutex<()>`, held from `document::read` to `document::write`; a poisoned lock is taken with
`PoisonError::into_inner`. `secrets::write` (`secrets.rs:186-189`) has the same remove-then-rename gap
(verified by review 2) and gets the same fix. `Survey.configs` loses its last reads in S5g (`mod.rs:461, 501`), so
S5g drops the field (clippy `-D warnings`); `survey` keeps the local list for `variables_named` until S5j.

**Settings (S5g-S5j).**
- `save_settings` without a bot writes `config.toml`; `SaveRequest.company`, `company_path`, `company_ids`,
  `add_company`, `shared_with_many`, `env_suffix`, `CompanySummary`, `emitter_model`, `reachable_by` and
  `missing_values` go (`mod.rs:288-290, 332-414, 428-432, 706-719, 795-857, 957-962`).
- `GroupRequest`, `save_group` and `/api/state.groups` go (`mod.rs:292-301, 459-463, 531-577`).
- `library::list(root, base)` names the bots that use an entry, by `load_bots`' own rule.
- `variables_named(base, bot_models)`; `company_provider_keys` (`schema.rs:1222-1265`) becomes the bot-model key.
- **Signing keys (review 2, must-fix 2).** Today `[auth] signing_key_envs` is named only in the per-company loop
  (`schema.rs:1132-1140`), not in the base half (`:1042-1116`). After S5h serve still needs those keys
  (`factory.rs:222-247`), so S5j names config.toml's own: "current signing key" and "previous signing key",
  path `auth.signing_key_envs`.
- **`SaveRequest` refuses unknown keys (should-fix 5).** `#[serde(deny_unknown_fields)]` (`mod.rs:279-285`), so a
  stale tab's `{company, values}` is a 400, not a write to `config.toml`. From S5h.

**The overlay loader (`tenant.rs`, S5h).** Deleted, about 250 lines: `PROCESS_OWNED` (`:65-93`), `load_one`
(`:250-261`), `load_overlay` (`:263-296`), `names_a_library_persona` (`:838-841`), `overlay` (`:851-890`), `holds`
(`:892-902`), `merge` (`:904-919`), the overlay argument of `resolve_datastore` and `datastore_of` (`:520-572`; the
section extraction stays), `TENANT_DIR`, and `TenantError::{Missing, Malformed, ProcessOwned}`.

**Bots in the admin (S5k-S5p).**
- `schema.rs` (S5k): `Owner { Config, Bot }`; `Shown { Always, Bots, NoBots }`. Sections:
  - new, `Bot`, `Shown::Bots`: Model (`model`), Persona (`persona`, `persona_text`), Modules (`modules`), Flows
    (`flow`, `rest_flow`), Reach (`whatsapp_numbers`, `web`);
  - `NoBots`: today's Persona, Modules, Shared flow and Rest flow sections (they are the one bot's);
  - new, `Config`, `Shown::Bots`: "What a bot takes when it leaves a field out" (`library.persona`,
    `persona.text`, `library.modules`, `library.flow`, `library.rest_flow`);
  - `Always`: Model (`PROCESS_MODEL`, now "the company's model; a bot may name its own"), and the rest;
  - deleted: the company Model section (`:204-253`), "The model every company inherits" and "The persona every
    company inherits" (`:745-769`), "This company" (`:822-848`).
- `document.rs` (S5l, S5m): `set_bot`, `add_bot`, `remove_bot` on the `[[bots]]` array of tables.
  An inline `bots = [{..}]` is refused with a message, not rewritten.
- **Add and save (S5l).** `POST /api/bot {id}`; `POST /api/settings {bot, values}` takes `Owner::Bot` fields only.
  For a bot, `modules: null` removes the key (inherit) and an array, empty included, is written (`[]` is none).
  The first bot takes `[whatsapp] phone_number_id` in the same write; the page confirms and offers `local`.
- **Name (S5b, S5l; answer b).** `BotSection` gains `pub name: Option<String>`; blank is no name. `load_bots`
  reads it and nothing at runtime uses it: it is not sent to the model, so a customer never sees it (the persona
  says what the bot calls itself). It is an `Owner::Bot` field in the Bot section ("Name"), saved through
  `POST /api/settings {bot, values: {name}}` like any other. The save refuses a name over 64 characters or with a
  control character; two bots may share a name (the page shows the id beside it). The page's Rename edits it.
- **The id cannot change (S5m).** It names the bot's learned file, ledger and `bots/<id>/`, starts every session
  id the bot has had, and is the token's `bot` claim. `id` is not a writable field (`field_of(Owner::Bot, "id")`
  is `None`), and `POST /api/bot/rename`, today's `refuse_rename` (`mod.rs:940-956`) reworded, is a 400 that
  says so and points at the name. No file is moved anywhere in S5.
- Both routes (`/api/bot/rename`, `/api/bot/remove`) are in the authenticated-route list of
  `every_api_call_needs_the_token_and_the_page_does_not` (`mod.rs:1102`).
- **Remove (S5m), `POST /api/bot/remove {id}`.** Deletes the entry, passes `would_start`, writes.
  - Left on disk, listed in the reply: the learned file, the ledger, `bots/<id>/`, the bot's sessions. Adding
    the id again picks the files up.
  - Refusals: an unknown id, and whatever `load_bots` refuses (for example `[whatsapp]` left with no number).
  - The last bot may go: the process is the one bot `local` again, and a single WhatsApp number moves back to
    `[whatsapp] phone_number_id`. No config key names another bot (checked: `BotSection`), so nothing else can
    dangle. Removing the first bot hands the store-wide evolution steps to the next (`tenant.rs:393`).
- **Rows (S5n).** `/api/state.bots[]`: `id`, `values` (all nine keys as written, `name` included), `model` (what the bot's
  emitter resolves to), `reach`, `problem`, `flows_without_default`. The shared-auth warning counts **web** bots
  (`factory.rs:192`).

**No tenant, no company-as-tenant (answer 5; S5q, S5r).** Measured lines to reword outside `admin/` and
`tenant.rs`: `factory.rs` 70, `clients.rs` 38, `config.rs` 38, `e2e.rs` 43, `recall_eval.rs` 28, `serve.rs` 27,
`main.rs` 13, `cli.rs` 5, `flowlib.rs` 2, `tests/datastore.rs` 2. Test functions named for a tenant or company:
`tenant.rs` 21, `admin/` 47 (most are deleted first), `factory.rs` 5, `clients.rs` 3, `serve.rs` 2,
`recall_eval.rs` 2, `e2e.rs` 1. Acceptance: `grep -rni tenant app/` prints nothing, and `grep -rni compan app/`
prints only the exceptions section 0 answer 5 lists (amended 7 Dec). The tenant lines in `crates/` and `CLAUDE.md` go in S5s.

**`crates/` and `CLAUDE.md` (S5s).** 77 lines: `engine` 37 (`dispatch.rs` 18, `turn/run.rs` 1, `tests/turn_loop.rs`
18), `channel-tcp` 23 (`lib.rs` 1, `tests/wire.rs` 22), `channel-http` 10, `identity` 3, `datastore` 2,
`channel-hub` 2. Every non-comment line is test code: test names (`one_tenants_flood_does_not_delay_another`,
`a_request_cap_ends_one_tenant_and_not_the_shard`, `two_tenants_on_one_endpoint_...`, and others), locals and
parameters, the helper `tenant_dispatcher`, one assertion message (`wire.rs:745`), and one refused-argument input
(`ns-datastore.rs:324`, `sync --tenant acme ...` becomes `sync --bot acme ...`; still an unknown flag, still
refused). No public item. `CLAUDE.md:3` "A multi-tenant conversational engine" becomes "A multi-bot
conversational engine".

**Algorithms.** All glue: linear scans over a handful of bots and a config of a few hundred lines. No hot path.

**Invariants kept.**
- Every save must load (`would_start` before `document::write`); one save is one write, under the save lock.
- A remove never deletes a file. A bot's id never changes once added; its name is only a label.
- The allowlist is `(owner, path)`. A save sends back what the page was given.
- Folder contents never stop startup. A secret never reaches the config or the browser.
- A bot id is checked before it becomes a path segment or a file name.

## 5. Tests. Tags are the commit that makes the change.
**Delta against the approved 37 deletions and 15 edits** (now **38 deletions, 19 edits**; needs the owner's yes):
- New edit, review 2 must-fix 3: [S5h] `mod.rs:2377`
  `a_library_reference_that_would_leave_the_directory_is_refused_at_the_save`. It posts `/api/company` and reads
  `tenants/acme.toml`, so it would panic at S5h. It is the path-traversal test: it now saves the `..` reference
  to `config.toml` through `/api/settings`; the refusal and "file unchanged" assertions stay, on `config.toml`.
  The bot variant is new in S5l.
- New edits, review 2 must-fix 3: [S5j] `schema.rs:1417` `the_process_s_own_whatsapp_keys_are_named` and
  `:1441` `the_test_chat_names_its_classifier_key` each lose their `.company` assertion (the field goes).
- New edit, review 2 must-fix 2: [S5j] `schema.rs:1449` `the_variables_listed_are_the_ones_the_config_names`:
  `[auth] signing_key_envs` moves into config.toml's text; the `ACME_NOW` assertion stays and now checks
  config.toml's own key, with the label "current signing key".
- Changed edit: [S5j] `schema.rs:1484` keeps its `ACME_NOW` assertion the same way (fixture moves to the base;
  the `.company` assertions go).
- New deletion, answer 1: [S5a] `recall_eval.rs:5406` `live_refuses_a_tenants_folder`.
- New deletion, answer 1: [S5a] `tenant.rs:1710` `a_tenants_folder_stops_startup_naming_it`. Its last assertion
  (`load_bots` yields one bot) is already made by `no_tenants_directory_means_one_tenant_with_todays_defaults`.
- No longer deleted, answer 2: `schema.rs:1521`, now an edit (below).
- New edit, answer 2: [S5j] `schema.rs:1521` `a_company_that_picks_its_provider_in_the_model_prefix_still_names_a_key`
  → `a_bot_that_picks_its_provider_in_its_model_names_a_key`: found by path `bots.acme.model`, not by company;
  `MISTRAL_API_KEY` stays.
- No longer an edit, answer 2: `try_chat.rs:997` `the_test_chat_model_is_the_company_s`. Both assertions stay; the
  fixture becomes a bot with `model = "acme-model"` [S5d].
- Edit, answer b: `mod.rs:2504` `a_company_cannot_be_renamed_and_the_refusal_says_why`. [S5k] only
  `Owner::Company` → `Owner::Bot`. [S5m] it becomes `a_bot_s_id_cannot_be_changed_and_the_refusal_says_why`:
  `/api/bot/rename`, still 400; "session id" stays; "store file" (there is one shared store now) becomes "learned";
  a new assertion that the reply names `name`; `field_of(Owner::Bot, "id").is_none()` stays. Same meaning.
- Fixture only, answer 1: [S5a] `recall_eval.rs:5359` `live_root` loses its overlay argument (12 call sites);
  [S5h] `mod.rs:1547` `admin_saves_config_with_bots_beside_a_tenants_folder` → `admin_saves_config_with_bots`,
  the folder lines go.
- Dropped from the reviewed draft's new tests: `a_tenants_folder_is_reported_not_read`,
  `a_bot_cannot_be_renamed_and_the_refusal_says_why` (the edited `mod.rs:2504` is that test).

**Deleted (38):**
- [S5a] the two above.
- [S5d] `tenant.rs`: `:1123` `a_company_with_two_flows_does_not_start_yet`; `:1140`
  `a_disabled_flow_does_not_count`; `:1154` `a_shared_flow_and_an_own_flow_are_refused_together`; `:1171`
  `a_company_config_without_its_library`. `admin/mod.rs:1243`
  `a_switched_off_flow_does_not_count_in_the_save_warning`.
- [S5g] `admin/mod.rs`: `:2217` `a_group_is_stored_on_the_company_and_read_back`; `:2296`
  `a_group_name_cannot_walk_out_of_its_table`.
- [S5h] `tenant.rs`: `:1448` `an_absent_overlay_key_keeps_the_base_value`; `:1472`
  `a_missing_tenant_overlay_is_refused_by_name`; `:1485` `a_malformed_tenant_overlay_is_refused_by_name`; `:1508`
  `an_overlay_naming_a_process_owned_key_is_refused`; `:1535` `an_overlay_naming_serve_token_env_is_refused`;
  `:1558` `an_overlay_naming_the_shard_cap_is_refused`; `:1628` `the_tenant_overlay_wins_over_the_base_datastore`;
  `:1658` `a_datastore_only_in_one_overlay_reaches_that_company_alone`.
- [S5h] `admin/mod.rs` (14): `:1649` `a_company_save_is_judged_merged_with_the_base`; `:1682`
  `a_new_company_gets_its_own_store_and_its_own_key_variable`; `:1719`
  `a_company_id_that_could_not_be_a_session_segment_is_refused`; `:1804` `a_key_two_companies_reference_says_so`;
  `:1834` `removing_a_key_two_companies_reference_is_refused_naming_both` (the check stays compiled until S5j but
  can no longer fire); `:1877` `a_company_can_be_given_its_own_model_and_its_own_key`; `:1936`
  `under_jwt_a_company_s_signing_key_counts_and_reaches_it`; `:2022` `each_file_takes_only_its_owner_s_fields`;
  `:2055` `a_second_company_under_shared_is_warned_about`; `:2156`
  `a_company_without_its_own_model_shows_the_process_one_as_inherited`; `:2186`
  `a_company_whose_overlay_the_loader_refuses_says_so`; `:2445`
  `a_company_whose_overlay_does_not_parse_still_has_a_row`; `:2477`
  `a_company_that_names_only_a_provider_is_not_called_inherited`; `:2809`
  `the_test_chat_line_does_not_make_a_company_key_shared`.
- [S5j] `admin/schema.rs`: `:1504` `a_company_without_its_own_provider_references_no_key`; `:1556`
  `a_company_with_its_own_key_is_a_reference_of_its_own`. `admin/secrets.rs`: `:462`
  `a_key_two_companies_reference_is_marked_shared_and_names_both`; `:487`
  `a_key_the_process_and_a_company_share_is_shared_too`; `:518` `one_company_naming_a_key_twice_is_not_shared`.
- [S5k] `admin/schema.rs`: `:1347` `no_company_field_is_one_the_loader_would_refuse`; `:1365`
  `the_ui4_fields_have_the_loader_s_owner`.

**Assertion edits (15):**
- [S5c] `tenant.rs:1088` `a_company_runs_the_one_flow_in_its_own_folder` → `a_bot_s_flow_is_found_in_its_own_folder`:
  bot `acme` names `flow = "orders"`; the two assertions keep their text and now mean "named and found there".
- [S5d] `mod.rs:1285` `each_company_saves_and_lists_its_own_flows` → `each_bot_...`: paths move to `bots/<id>/`.
- [S5d] `mod.rs:1354` `flows_of_an_unknown_company_are_refused` → `..._bot_...`: `!tenants/nobody` → `!bots/nobody`.
- [S5d] `mod.rs:1380` `sample_flows_load_into_the_company` → `..._the_bot`: the three paths move to `bots/`.
- [S5d] `mod.rs:2087` `a_company_with_two_flows_can_still_save_its_settings` →
  `a_bot_with_two_flows_in_its_folder_saves_and_still_loads`: a `config.toml` save; the `summaries[0].problem`
  assertion is replaced by the new rule, `tenant::load_bots` on the saved file is `Ok`.
- [S5e] `mod.rs:1409` `the_shell_carries_the_flows_tab_and_the_company_picker` → `..._the_bot_picker`:
  `id="shell-company"` → `id="shell-bot"`, `query.set("company", id)` → `query.set("bot", id)`.
- [S5h] `mod.rs:1976` `a_bot_field_saves_to_the_company_file_or_without_one_to_config` →
  `a_bot_tab_field_saves_to_config_toml`: the company-file half is removed.
- [S5h] `mod.rs:2575` `the_datastore_keys_are_labelled_as_used`: the overlay half is removed; [S5j] removes
  `search["process"] == true`.
- [S5h] `mod.rs:2708` `router_pointer_and_recall_save_to_the_company_file_and_models_does_not` →
  `router_pointer_and_recall_save_to_config_toml`: values asserted in `config.toml`; the two refusals removed.
- [S5j] `schema.rs:1484` `every_reference_carries_its_path_and_its_owner` → `every_reference_carries_its_path`.
- [S5j] `schema.rs:1521` (delta above).
- [S5j] `mod.rs:2780` `the_keys_list_the_test_chat_classifier_key`: `jev["shared"] == false` is removed.
- [S5k] `schema.rs:1333` `only_a_listed_path_may_be_written`: owners become `Config` and `Bot`.
- [S5k] `schema.rs:1400` `the_fields_the_page_dropped_are_not_writable`: the loop runs over `Config` and `Bot`.
- [S5k, S5m] `mod.rs:2504` (delta above).

- [S5j] `schema.rs:1417`, `:1441`, `:1449` (delta above).
- [S5h] `mod.rs:2377` (delta above).

**Fixture or identifier only, assertions unchanged:**
- [S5d] `?company=acme` → `?bot=acme` and a `[[bots]]` fixture: `mod.rs:1210`; `flows.rs:877, 899` and `company()`
  (`:871`); `try_chat.rs:997, 1484, 1536, 1593, 1637, 1672, 1825, 1855, 1933` and the helpers at `:1464, 1754`.
  The eight set-mode bodies were not read in full: if one asserts a `tenants/` path, stop and report.
- [S5g] `mod.rs:2331` and `library.rs:241` (bots `acme` and `beta`; the lists stay); the four `Admin { .. }` test
  helpers gain the lock field (`mod.rs:1081`, `flows.rs:614`, `try_chat.rs:1018, 1473`).
- [S5j] `schema.rs:1539, 1573`; the `secrets.rs` helper `wanted()`.
- [S5m] `mod.rs:1102`: the two new routes join its list.
- [S5k] `schema.rs:1410` (`Owner::Process` → `Owner::Config`). [S5l] `mod.rs:1102` (`/api/company` → `/api/bot`).
- [S5q, S5r] test functions renamed, no body change: the counts in section 4.
- [S5s] `crates/` test names, locals, the `tenant_dispatcher` helper, the `wire.rs:745` message and the
  `ns-datastore.rs:324` input (section 4). No expected value changes.
- Verified by review 2, no edit: `mod.rs:1455` and `:2528`; the `try_chat.rs` set-mode tests assert no
  `tenants/` path (fixtures only).

**New:**
- [S5b] `tenant.rs`: `a_bot_s_model_replaces_the_emitter_s_and_the_next_bot_keeps_the_company_s`;
  `a_prefixed_bot_model_brings_its_provider_s_endpoint_and_key` (with `[llm.emitter] api_key_env` set);
  `a_bot_on_another_provider_drops_the_emitter_s_shape`; `a_bot_s_model_leaves_the_store_and_encoder_on_shared_llm`
  (a first bot on `mistral:` with `[recall] encoder = "remote"`: the encoder's endpoint and key are config.toml's,
  and swapping the two bots changes nothing); `the_judge_runs_on_shared_llm_not_the_bot_s_model`;
  `the_summarizer_follows_a_bot_s_model_unless_config_names_one`; `a_blank_bot_model_is_no_model`;
  `ns_model_still_overrides_every_bot`.
- [S5c] `tenant.rs`: `a_bot_s_own_flow_beats_the_shared_one_of_that_name`;
  `a_flow_not_in_the_bot_s_folder_is_read_from_the_library`;
  `a_broken_flow_in_the_bot_s_folder_is_refused_not_skipped`; `flows_a_bot_does_not_name_change_nothing`;
  `the_implicit_bot_reads_no_own_folder`; `a_switched_off_default_flow_is_not_run_and_the_bot_starts`.
- [S5d] `mod.rs`: `a_request_naming_a_company_is_refused`; `a_bot_named_in_no_bots_entry_has_no_flow_folder`;
  `the_state_lists_bots_as_objects_with_an_id`. `flows.rs`: `a_bot_flow_that_stands_in_for_a_shared_one_says_so`.
  `try_chat.rs`: `a_bot_s_rest_flow_beats_the_library_s`.
- [S5e] `mod.rs`: `the_shell_and_the_editor_ask_for_a_bot` (`SHELL` holds "Shared library"; `SHELL` and the
  served `flows.js` hold none of `?company=`, `get("company")`, `state.companies`, `switchCompany`).
- [S5f] `try_chat.rs`: `a_test_chat_session_starts_with_its_bot`;
  `one_chat_s_bots_share_what_the_customer_told_one` (a detail remembered under `sales` shows in `returns`'s
  state); `each_bot_keeps_its_own_log_in_one_chat`; `another_chat_reads_nothing_of_it`.
- [S5g] `document.rs`: `a_write_never_leaves_the_file_missing`; `secrets.rs`:
  `a_key_write_never_leaves_the_env_file_missing`; `mod.rs`: `two_saves_at_once_both_land`.
- [S5h] `mod.rs`: `a_save_naming_an_unknown_key_is_refused_and_writes_nothing` (a stale tab's `{company, values}`).
- [S5i] `mod.rs`: `the_settings_script_reads_no_company`.
- [S5j] `schema.rs`: `a_bot_without_a_model_names_no_key_of_its_own`. `mod.rs`:
  `under_jwt_the_signing_keys_are_in_the_keys_tab` (replaces the deleted `mod.rs:1936`: both keys listed, labelled
  current and previous, and removing one that `[auth]` names is refused).
- [S5b] `tenant.rs`: `a_bot_s_name_is_read_and_a_blank_one_is_none`.
- [S5k] `schema.rs`: `every_bot_field_is_a_key_a_bots_entry_accepts`.
- [S5l] `document.rs`: `a_bot_key_is_set_in_its_own_entry_and_nothing_else_moves`;
  `clearing_a_bot_key_removes_it`; `adding_a_bot_appends_an_entry_that_parses`;
  `an_inline_bots_array_is_refused_not_rewritten`; `an_unknown_bot_is_refused`.
- [S5l] `mod.rs`: `a_new_bot_is_a_bots_entry_and_a_taken_id_is_refused`;
  `a_bot_id_that_is_not_a_file_name_is_refused`; `the_first_bot_takes_the_whatsapp_number_in_the_same_write`;
  `adding_the_first_bot_says_what_it_leaves_behind`;
  `a_bot_field_saves_into_its_entry_and_a_company_field_is_refused_there`;
  `a_bot_save_that_would_not_load_changes_nothing`; `a_bot_s_empty_module_list_is_written_and_null_removes_it`;
  `a_bot_can_be_given_its_own_model`; `a_bot_reference_that_would_leave_the_directory_is_refused_at_the_save`
  (`persona`, `modules` and `flow` each holding `..`; `config.toml` unchanged);
  `renaming_a_bot_changes_only_its_name` (`name` written in its entry; `id`, the other keys, the other bots, the
  learned file, the ledger and `bots/<id>/` unchanged); `a_name_too_long_or_with_a_control_character_is_refused`.
- [S5m] `document.rs`: `removing_a_bot_keeps_the_others_and_the_comments`.
- [S5m] `mod.rs`:
  `removing_a_bot_leaves_its_files_and_says_which`; `removing_the_last_bot_gives_the_number_back`;
  `a_remove_that_leaves_whatsapp_unanswered_is_refused_and_changes_nothing`;
  `an_unknown_bot_cannot_be_removed`.
- [S5n] `mod.rs`: `a_bot_s_row_carries_every_key_as_written`; `posting_a_row_s_values_back_changes_nothing`;
  `saving_one_bot_section_keeps_the_bot_s_other_keys`; `a_bot_the_loader_refuses_says_so_on_its_row`;
  `a_bot_s_row_shows_the_model_it_runs`; `two_web_bots_under_shared_are_warned_about_and_one_is_not`.
- [S5o] `flows.rs`: `the_first_flow_saved_for_a_bot_becomes_its_default`;
  `a_second_flow_does_not_move_the_default`; `the_flow_list_names_the_default_own_or_inherited`;
  `making_a_flow_the_default_writes_the_bot_s_flow_key`; `a_default_naming_no_flow_is_refused_at_the_save`.
  `mod.rs`: `a_bot_with_flows_and_no_default_is_warned_about_not_refused` (the list, the row, and `load_bots` Ok);
  `a_switched_off_default_is_warned_about_and_never_made_default`.
- [S5p] `mod.rs`: `the_settings_script_edits_bots` (`SETTINGS_JS` holds `/api/bot/remove`, the `name` field,
  `state.bots`, and the "its own list" switch's `null`).
- [S5r] `mod.rs`: `no_page_text_says_tenant_or_company` (`SHELL` and the three assets, lower-cased, hold neither).

## 6. Commits, in order. Each passes `node scripts/verify.mjs` and ends on a commit.
Nineteen commits (S5a-S5s). Cargo gates use `--target-dir ../t-s5 -j 8`; `verify` builds in its own `target/verify`. Check
once for a running `cargo` or `rustc` before the first build. Pre-read counts are lines read before the first
edit; tests are read one at a time while editing; whole-item deletions are done by name. Line numbers move after
each commit: find items by name. `verify` runs clippy with `-D warnings`, so each item is deleted in the commit
that removes its last non-test caller. Each commit also updates plan §8 and `docs/plans/README.md`. Each section
below is that run's `Start here` block.

**S5a: nothing looks for `tenants/`.** Net about -90. Pre-read about 150 lines.
- Read: `main.rs:90-100`; `recall_eval.rs:2700-2712, 5355-5415`; `tenant.rs:176-184, 236-246, 505-518, 1705-1731`.
- Steps: delete `refuse_legacy_tenants`, `LegacyTenants` and both callers. `TENANT_DIR` stays until S5h. Reword
  the doc comments at `tenant.rs:17` and `:307` that link the deleted function (a broken intra-doc link).
- Docs: `connecting-clients.md:102`, `README.md:142`, `config.example.toml:182`.
- Tests: [S5a]. Gate: `cargo test -p ns-app`. Catches: a start-up that still stops beside the folder.

**S5b: a bot may name its model.** Net about +110. Pre-read about 250 lines.
- Read: `config.rs:95-128, 1220-1232, 1378-1398, 1419-1445`; `tenant.rs:298-408`; `main.rs:122-130`;
  `serve.rs:62-72, 128-136`; `models.rs:170-195`; `factory.rs:960-1012`; grep `models::store` in `app/src`.
- Steps: `BotSection.model` and `BotSection.name`; `apply_bot_model` (with the shape clear); `BotConfig.shared_llm`; `load_bots` calls
  it; the store, the encoder and the judge read `shared_llm`. Docs: `config.example.toml`'s `[[bots]]` block,
  `connecting-clients.md`. Net about +150.
- Tests: [S5b]. Gate: `cargo test -p ns-app tenant::`, then `cargo test -p ns-app`.
- Catches: a bot on another provider's endpoint with config.toml's key; a summarizer left on the wrong model;
  every bot's embeddings or judge calls sent to the first bot's provider.

**S5c: a bot's flow is looked up in its own folder first.** Net about +90. Pre-read about 260 lines.
- Read: `tenant.rs:298-408, 590-600, 664-698, 935-956, 1078-1122`.
- Steps: `BOT_DIR`, `bot_flow_root`; `resolve_library(.., own)`; the implicit bot and `load_overlay` pass `None`;
  a switched-off default is not run (answer c).
- Tests: [S5c]. Docs: `flows-spec.md:17-27`. Gate: `cargo test -p ns-app tenant::`.
- Catches: a bot on another bot's flow; a broken own flow silently replaced by the shared one.

**S5d: the Flows routes and the test chat take `?bot=`.** Net about -200. Pre-read about 400 lines.
- Read: `admin/mod.rs:240-264, 437-468, 1231-1241`; `flows.rs:10-95, 126-135, 183-207, 868-875`;
  `try_chat.rs:180-200, 233-263, 775-803, 945-958, 1464-1471, 1754-1764`; `tenant.rs:723-810`.
- Steps: `flow_root`; `flows.rs` (`bot`, the save note, the warning removed); `model_config(root, bot)`,
  `rest_flow`, `route`; `/api/state` gains `bots: [{id}]`; delete `company_config`, `company_flow_root`,
  `resolve_own_flows`, `TenantError::CompanyFlows`; `load_one` stops reading flow folders.
- Tests: [S5d]. Docs: `flows-spec.md:142-146`. Gate: `cargo test -p ns-app admin::`, then `-p ns-app`.
- Catches: a flow saved under an unknown bot, or into the library by an old page.
- Known gap for one commit: the page still sends `?company=` and gets 400 with a company chosen.

**S5e: the shell's picker and the editor name a bot.** Net about 0. Pre-read about 250 lines.
- Read: `ui/index.html:136-256`; the 60 `flows.js` lines naming a company (grep); `mod.rs:1409-1424`.
- Steps: the picker reads `state.bots[].id`, has "Shared library" and no auto-select; `?bot=`; `switchBot`;
  every label and the map mode say bot.
- Tests: [S5e]. Manual: two `[[bots]]`; a saved flow lands in `bots/<id>/flows/`, and in `flows/` for the library.
- Gate: `cargo test -p ns-app admin::`.

**S5f: one test chat, several bots.** Net about +90. Pre-read about 260 lines.
- Read: `try_chat.rs:114-178, 303-310, 406-436, 671-700, 877-937`; `factory.rs:1076-1085`;
  `flows.js:2500-2506, 2738-2746`.
- Steps: `session_of(bot, chat)`; `scope_of` is `fact_scope`; `chatId` kept in `sessionStorage`, renewed by "new
  chat".
- Tests: [S5f]. Gate: `cargo test -p ns-app admin::try_chat`.
- Catches: one bot not seeing what the customer told the other; two bots writing one log.

**S5g: library entries name bots; the group routes go; saves cannot lose the file or each other.** Net about -150.
Pre-read about 300 lines.
- Read: `library.rs:56-185, 241-283`; `mod.rs:90-97, 292-301, 459-463, 493-504, 531-577`; `document.rs:184-204,
  322-342`.
- Steps: `library::list(root, base)`; delete the group routes; drop `Survey.configs`; `document::write` and
  `secrets::write` without `remove_file`; the lock.
- Tests: [S5g]. Gate: `cargo test -p ns-app admin::`.
- If the rename does not replace the file on this PC, stop and report: do not put the `remove_file` back.

**S5h: the admin reads and writes `config.toml` only; the overlay loader and `TENANT_DIR` are deleted.** Net about
-1,050. Pre-read about 350 lines.
- Read: `mod.rs:279-285, 316-330, 437-468, 582-704, 721-791, 965-977`; `tenant.rs:520-572`.
- Steps: delete the section 4 lists by name (`mod.rs`, then `tenant.rs`, then the test helper `tenants()`,
  `tenant.rs:936-945`); `survey` reads the base only and passes no bot models yet; `would_start(doc)`;
  `save_settings` takes both owners into `config.toml`; `SaveRequest` gets `deny_unknown_fields`. `remove_secret` keeps its `owners_referencing` check
  (`mod.rs:897`) and `refuse_rename` stays, both until their own commits. `/api/state` sends `companies: []`,
  `summaries: []`, `company: {values: {}}` until S5j.
- Comments: `main.rs:94-96`; `tenant.rs:11, 16-21, 306-307`; `schema.rs:534-535, 896`; `config.rs:84`;
  `admin/mod.rs:91`.
- Tests: [S5h] (22 deletions by name, 4 edits, 1 fixture, 1 new). Gate: `cargo test -p ns-app`.

**S5i: the settings page forgets companies.** Net about -130 (JS). Pre-read about 300 lines of `settings.js`.
- Read: `settings.js:9-14, 64-110, 203-232, 313-335, 531-660, 817-828`.
- Steps: remove `company`, `target`, `whoseNote`, `sharedWithMany`, `companiesSection`, `sharingNote`,
  `unusedUnderShared` and the `companyId` parameters; `sectionsOn` shows `always` and `nocompany` sections.
- Tests: [S5i]. Manual: every tab draws and saves. Gate: `cargo test -p ns-app admin::`.

**S5j: keys without companies, with each bot's model.** Net about -280. Pre-read about 380 lines.
- Read: `schema.rs:1026-1326`; `secrets.rs:40-95, 173-180, 196-295`; `mod.rs` `remove_secret`.
- Steps: `variables_named(base, bot_models)`; `company_provider_keys` becomes the bot-model key under
  `bots.<id>.model`; delete `Reference.company`, `SecretStatus.{companies, process, shared}`,
  `owners_referencing` with its check; name config.toml's signing keys; drop the three placeholders; the `.env` header no longer names
  `tenants/*.toml` (`secrets.rs:175`; if a test asserts that line, stop and ask).
- Tests: [S5j]. Gate: `cargo test -p ns-app admin::`. Catches: a bot's provider key missing from the Keys tab.

**S5k: the schema knows bots.** Net about +80. Pre-read about 260 lines.
- Read: `schema.rs:42-150, 1333-1416` and the section titles (grep `title:`); `mod.rs` `save_settings`.
- Steps: `Owner { Config, Bot }` (the owner argument of `field()` goes; `bot_field()` for the new ones);
  `Shown { Always, Bots, NoBots }`; the section table; `sectionsOn` in `settings.js` reads `nobots` (one line).
- Tests: [S5k]. Gate: `cargo test -p ns-app admin::`.

**S5l: bots are added and their fields saved.** Net about +300. Pre-read about 330 lines.
- Read: `document.rs:71-165`; `mod.rs` `save_settings`, `to_setting` (`:996-1040`), `route`;
  `tenant.rs:308-327, 423-472`.
- Steps: `document::{set_bot, add_bot}`; `/api/settings {bot}` with the three-state `modules`; `/api/bot`.
- Tests: [S5l]. Gate: `cargo test -p ns-app admin::`, then `-p ns-app`.
- Catches: a save that rewrites another bot or drops a comment; `modules = []` turned into "inherit".

**S5m: bots are removed; the id cannot change.** Net about +110. Pre-read about 150 lines.
- Read: `mod.rs` `refuse_rename` (`:940-956`), `/api/bot` as S5l left it; `tenant.rs:484-505`;
  `document.rs` `set_bot`, `add_bot`.
- Steps: `document::remove_bot`; `refuse_rename` reworded for `/api/bot/rename` (the id cannot change; change the
  name); `/api/bot/remove`; both routes in the `mod.rs:1102` list.
- Tests: [S5m]. Gate: `cargo test -p ns-app admin::`.
- Catches: an id changed under its files, conversations or tokens; a remove
  that leaves a config that does not load.

**S5n: bots are read.** Net about +220. Pre-read about 220 lines.
- Read: `mod.rs` `survey`, `state`, `values_of` (`:978-995`); `tenant.rs:106-184`; `factory.rs:185-195`.
- Steps: the rows (`values` from the document, `model`, `reach`, `problem`); the web-bot warning.
- Tests: [S5n]. Gate: `cargo test -p ns-app admin::`. Catches: a form that would erase a key it was not shown.

**S5o: the default flow.** Net about +170. Pre-read about 250 lines.
- Read: `flows.rs:10-95, 126-222` as S5d left them; `mod.rs` `save_settings` entry; the flow-list render in
  `flows.js` (grep `api/flows`).
- Steps: `default` in the list; the first-save default; the warning in the list and `flows_without_default` on
  the row; the mark and "Make default" in the editor.
- Tests: [S5o]. Manual: save a first flow for a bot, see it marked; make another the default; restart serve.
- Gate: `cargo test -p ns-app admin::`. Catches: a bot with flows that silently runs none.

**S5p: the bot list and the bot form on the page.** Net about +200 (JS). Pre-read about 250 lines.
- Read: `settings.js` `collect`, `control`, `sectionsOn`, `sectionForm`, `saveValues`, `personaSection`, `botTab`,
  `advancedTab`, `render`, as S5i left them.
- Steps: the bot table (name, or the id when blank, with the id beside it) with Add, Rename and Remove. Rename
  edits the name in place. Add and Remove confirm in words first: the first add (what `local` leaves, `local`
  offered; the id cannot change later), a remove (what stays on disk). A
  `bot` section is filled from the row's `values`; the "its own list" switch; `fieldShown` hides
  `whatsapp.phone_number_id` while bots are listed.
- Tests: [S5p]. Manual: add two bots, rename one, remove one, set one's modules to none and its model; check
  `config.toml` and the files; restart `ns-app serve`.
- Gate: `cargo test -p ns-app admin::`.

**S5q: `tenant.rs` becomes `bots.rs`; `admin/` says bot.** Net about 0. Pre-read about 200 lines (grep output).
- Read: `tenant.rs:106-246`; `grep -n -i -E 'tenant|compan'` over `bots.rs` and `admin/*.rs`.
- Steps: `git mv`; `TenantError` → `BotError`, fields, Display prefix; test functions and comments in both;
  `cargo check -p ns-app --tests` after each rename.
- Gate: `cargo test -p ns-app`. Catches: a missed call site; a Display string a test asserts.

**S5r: the rest of `app/` and the docs say bot.** Net about 0. Pre-read about 300 lines (grep output).
- Read: the same grep over `app/src/*.rs` and `app/tests/` (counts in section 4); `connecting-clients.md:86-104`;
  `try_chat.rs:303-310`.
- Steps: comments, test names and the `clients.rs:68` message; no assertion changes; the forgetting text and
  the `factory.rs:648` comment (section 3).
- Docs: `README.md`, `connecting-clients.md`, `flows-spec.md`, `config.example.toml`.
- Tests: [S5r]. Gate: `grep -rni tenant app/` prints nothing; `cargo test -p ns-app`.
- If a rename would need an assertion's text changed (for example `e2e.rs`'s `PerTenantToken`), it is an
  identifier: change it. If an assertion's expected string says tenant or company, stop and ask.
- Gate also: `grep -rni compan app/` prints nothing.

**S5s: `crates/` and `CLAUDE.md` say bot.** Net 0. Pre-read about 80 lines (grep output).
- Read: `grep -rn -i tenant crates/ CLAUDE.md`; around each non-comment hit (section 4 lists them).
- Steps: comments, test names, locals, `tenant_dispatcher` → `bot_dispatcher`, the `wire.rs:745` message, the
  `ns-datastore.rs:324` input, `CLAUDE.md:3`. `cargo check --workspace --tests` after each crate.
- Tests: [S5s]. Gate: the section 0 grep over `app/ crates/ CLAUDE.md README.md docs/ config.example.toml`
  (not `docs/plans/`) prints nothing; `node scripts/verify.mjs`.
- If a hit is a public item, or an assertion's expected value says tenant, stop and ask.

## 7. Risks and unverified points
- **Size.** Nineteen commits. S5d and S5h are the heavy runs. No commit moves a file.
- **Remove while `ns-app serve` runs:** the running process keeps answering as the removed bot until it
  restarts, and may write its learned file or ledger again. The confirmation says to restart serve.
- **The page is thinly tested:** string tests and `node --check` catch a leftover name or a syntax error, not a
  wrong form. The inline script of `index.html` gets neither.
- **Security paths touched:** the save allowlist (S5k); paths built from a bot id (S5c, S5d, S5m); the key
  removal check (S5j); the config write (S5g). The token, loopback and secret handling are not.
- **Behaviour changes under serve:** a `tenants/` folder no longer stops it (S5a); a bot's `model` and its own
  flow folder are read (S5b, S5c). No fixture or example has `bots/` today (grep).
- **Shared `[llm]` for the store, encoder and judge (S5b)** adds a field to `BotConfig` read by serve and the
  factory. The judge split is unread past `factory.rs:1012`; S5b stops if it needs a new type.
- **A switched-off default now runs no flow** (S5c), where today it runs. The owner's answer c.
- **Not checked:**
  - where `toml_edit` renders a pushed `[[bots]]` table when the document ends in another table;
  - whether `nsdatastore::DatastoreConfig::from_text_if_present` accepts a whole config text (S5h keeps the
    section extraction);
  - `std::fs::rename` over an existing file on this PC (S5g's config and `.env` writes);
  - the page JS beyond a grep (review 2); engine consumers of `{bot}/try/{chat}` session ids;
  - that each bot's event log keeps values `forget_all` purged (section 3);
  - whether any assertion string outside `admin/` and `tenant.rs` says tenant or company (S5r stops if so);
  - the addition estimates in section 1.
- Nothing was compiled.
