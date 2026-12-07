# S5 spec: the admin edits one company and its bots; the overlay loader goes; tenant becomes bot in the app

State: **Drafted 7 Dec, reviewed by Fable 7 Dec (approve with changes, applied), waiting for the owner.** Base
`single-company` 6613472 (docs only on top of main 597d206; the S3 and S4 specs are now in `docs/plans/archive/`).
Code line numbers are on that HEAD. This was read-only research: nothing was compiled or run. Package: `ns-app`
only (Rust, plus `app/src/admin/ui/*.js` and `index.html`). No library crate changes.

## 0. Owner decisions this spec asks for
The owner delegated the pick on 0.4, 0.6, 0.9 and 0.10 to the reviewer. Its picks are the recommended answers
here; the first draft's answer is kept as the alternative.
1. **The admin writes `config.toml` only, `[[bots]]` included.** It never reads or writes `tenants/`.
   - When a `tenants/` folder exists the admin still starts and shows the `LegacyTenants` message as a banner
     (`/api/state` gains `legacy`). `admin_saves_config_with_bots_beside_a_tenants_folder` stays as it is.
   - Alternative: the admin refuses to start beside `tenants/`, as serve does. Rejected: the admin is the tool that
     fixes the config, and that test would need an assertion edit.
2. **Editable per bot: the `BotSection` keys except `id`** (`config.rs:102-128`): `persona`, `persona_text`, `flow`,
   `rest_flow`, `modules`, `whatsapp_numbers`, `web`. **Everything else is the company's and is shown once:** model
   and keys, `[chat]`, the socket, web chat, the WhatsApp account's secrets, `[datastore]`, `[router]`, `[pointer]`,
   `[recall]`, `[auth]`, `[store]`, `[serve]`, `[models]`. **No config-schema change.**
   - Alternative: per-bot model or `[chat]` labels. That is a new `BotSection` key each, and plan §7.1 says models
     are shared.
3. **Bots are added and edited from the page; not removed, not renamed** (as companies today).
   - Adding the first bot replaces the implicit bot `local` and cannot be undone from the page. In the same write
     `[whatsapp] phone_number_id` moves into that bot's `whatsapp_numbers` (otherwise `check_bot_numbers` or
     `unanswered_whatsapp` refuses every way out, `tenant.rs:427-437, 468-470`).
   - The page asks for confirmation and offers the id `local`. With another id, tokens minted for `local` are
     refused and `local/...` sessions are no longer mined. With any id, `learned.toml` is left behind (the bot
     reads `learned.<id>.toml`). The reply's `warning` says which of these apply.
   - Alternative: also remove a bot from the page. About +40 lines and 2 tests. Not in S5.
4. **A bot's `flow = "x"` is looked up in `bots/<id>/flows/x/` first, then in the shared `flows/x/`
   (recommended).** The folder's contents never decide which flow runs and never stop startup. No schema change.
   The Flows tab edits `bots/<id>/flows/` for a chosen bot and `flows/` for "Shared library"; the test chat runs
   the chosen bot's whole folder as a set, as it does for a company today. `bots/<id>/flows/` is a new on-disk
   layout, the one hard-to-reverse choice here. The implicit bot `local` has no folder.
   - Alternative (the first draft): the folder itself decides. One enabled flow in it runs; two stop startup;
     the folder beats an inherited `[library] flow`; the folder beside the bot's own `flow` is refused. Rejected
     by the review: one editor save or "Load samples" for a bot that names a `flow` would stop startup for every
     bot (`main.rs:110`). It would also need a save refusal for such bots and a second loader for the save gate.
   - Alternative: `flows = ["a", "b"]` names in the shared library. A config-schema change.
5. **Page and server names:** `?company=` becomes `?bot=` (a request that still sends `?company=` gets 400),
   `/api/company` becomes `/api/bot`, `/api/state` lists `bots` (objects with `id` from the first commit that
   sends them) in place of `companies`, `summaries` and `company.values`. The page is compiled into the binary,
   so nothing outside reads these. Old `/flows?company=` bookmarks stop working.
6. **The group routes are dropped (recommended).** `ui/` never calls `/api/group` (grep: 0 matches for `group` in
   the three page files) and nothing at runtime reads `AppConfig.groups` (grep). The `[groups]` config key and
   `tenant.rs`'s `groups_are_stored_and_change_nothing_about_the_tools` stay. Two tests go.
   - Alternative (the first draft): `/api/group` writes `[groups]` in `config.toml`; 2 assertion edits instead.
7. **The Keys tab loses "shared between companies":** one file names every key. `Reference.company`,
   `SecretStatus.{companies, process, shared}`, `owners_referencing` and the removal refusal go.
8. **Five tabs stay.** The bot list moves from Advanced to the Bot tab; Model and Buttons-and-forms stay there under
   a "Company" heading. Alternative: a sixth tab "Company" (one `Tab` variant, shell and JS edits).
9. **The admin test chat is left as it is (recommended):** its own in-memory store per chat, its `try-<chat>`
   session, and `scope_of` unchanged (`fact_scope("try-x")` is the identity, `factory.rs:2011`). Only the stale
   comment at `try_chat.rs:307` is fixed.
   - Alternative (the first draft): `scope_of` calls `factory::fact_scope`. No value changes, one more coupling.
   - Alternative: sessions `{bot}/try/{chat}` and a store shared by a chat id's bots. About +60 lines plus JS.
10. **Forgetting stays shared across bots (recommended); S5 only corrects the documentation** (section 3).
11. **Renames (S5l):** module `tenant` → `bots` (`tenant.rs` → `bots.rs`); `TenantError` → `BotError`, its `tenant`
    fields → `bot`; the Display prefix `tenant "x":` → `bot "x":` (no test asserts it, checked by grep);
    `TENANT_DIR` → `LEGACY_TENANT_DIR`. `refuse_legacy_tenants` and `LegacyTenants` keep their names: they name
    the folder. Test functions are renamed only in `bots.rs` and `admin/`.
12. **Public items, traits, crates, dependencies: none.** Everything is `pub(crate)` in `ns-app`. `toml_edit`
    0.22.27 is already a dependency; `ArrayOfTables::{iter_mut, push}` and `Item::as_array_of_tables_mut` exist in
    that version (read in the registry source).
13. **The 37 test deletions and 15 assertion edits in section 5. Twelve commits** (section 6).

## 1. Where the plan is wrong against the code
- **"About -300 (not measured)".** Measured: about 2,000 lines go (ranges in sections 4 and 5). Estimated: about
  1,000 come in (bot editing about 400, new tests about 450, JS about 150). Expect about **-1,000 net**.
- **"The company list becomes a bot list"** understates it. The company pages are a second configuration system:
  overlay files, a store and key per company, shared-key detection, own flow folders. What S5 keeps already
  exists: with no `tenants/`, every field saves to `config.toml` ("the process is the one company",
  `admin/mod.rs:731-735`). S5 makes that the only mode, then adds `[[bots]]` editing, which does not exist:
  `document::set` (`document.rs:77`) only walks tables.
- **§4 "its flows folder".** No bot has one. `load_bots` reads only the shared `flows/<id>/`
  (`tenant.rs:670-697`); own folders exist under `tenants/<id>/flows/` and only the admin reads them (`load_one`,
  `tenant.rs:251-261`).
- **Shared forgetting, as the S4 review and `connecting-clients.md:92-94` state it.** Under serve no hand-off
  fires: `hand_off` returns at `run.rs:1201` unless `cfg.flows` holds two or more flows, and serve sets
  `flows: None` (`factory.rs:651`). The text also misses `forget_all` (`builtins.rs:617`).
- **S4a's note "usage strings in `clients.rs` and `cli.rs` still say tenant"** (plan §8). `cli.rs` has none left.
  `clients.rs` has one message (`:68`) and comments.
- **§6 "admin company-endpoint tests not yet inventoried".** Inventoried in section 5.
- **One review point not taken as written.** Must-fix 1 asked to refuse a flow save for a bot whose entry sets
  `flow`. With the recommended 0.4 a folder cannot stop startup, so there is nothing to refuse: a flow saved under
  the bot's `flow` name is the bot's own version of it, and the save note says it now stands in for the shared
  one. The picker's "Shared library" entry and the end of auto-select are taken. If the owner picks the
  first-draft 0.4 instead, the refusal comes back with it.

## 2. What the admin reads and writes today
- **Reads:** `config.toml`; `tenants/*.toml` (`company_ids`, `mod.rs:706-719`; `survey`, `:582-672`, which runs
  `tenant::load_one` per company); `tenants/<id>/flows/` (`flow_root`, `:244-264`); `personas/`, `modules/`,
  `flows/`; `.env`.
- **Writes:** `config.toml` (`save_settings` without a company); `tenants/<id>.toml` (`save_settings` with one,
  `add_company` `:795-837`, `save_group` `:539-577`); `tenants/<id>/flows/` and `flows/`; the library; `.env`.
- **Size (measured):** `admin/*.rs` 8,724 lines (`mod.rs` 2,869, `try_chat.rs` 1,980, `schema.rs` 1,582,
  `flows.rs` 952, `secrets.rs` 538, `document.rs` 432, `library.rs` 371); `ui/` 4,380 (`flows.js` 2,797,
  `settings.js` 852, `app.css` 470, `index.html` 261). Lines naming a company: `mod.rs` 235, `schema.rs` 118,
  `settings.js` 83, `try_chat.rs` 74, `flows.js` 72, `secrets.rs` 43, `flows.rs` 29, `index.html` 26.

## 3. Forgetting across bots (decision 0.10)
Facts are scoped by customer (`{channel}/{subject}`), so a forget in one bot is a forget for all. Three paths:

| Path | Where | What it removes | Reachable under serve |
|---|---|---|---|
| the model's `forget_fact` | `builtins.rs:518-580` | one key, soft-deleted | yes |
| `forget_all`, after the customer confirms | `builtins.rs:596-620` | every fact row of the customer | yes |
| a hand-off edge's `forget` roles | `run.rs:1215-1262` | the target flow's role keys | no: needs a flow set of two or more |

- **Option A, keep and document (recommended, in S5l).** A customer who tells one bot to forget something is
  telling the company. `connecting-clients.md` then says: `forget_all` hard-deletes the customer's facts for every
  bot (`purge_facts` is `DELETE FROM facts WHERE scope`, `memory-sqlite/src/lib.rs:1727`), while each bot's event
  log keeps the values it was told (per the review; the log rows were not re-read here); hand-offs do not run
  under serve yet. A comment at `factory.rs:648` says that turning `flows` on makes hand-off forgets shared.
- **Option B, a hand-off forgets only what this bot's session set.** Before each forget, the engine looks in this
  session's log for a write of that key (the log is per bot). Cost: `ns-engine` only, about 30 lines and 2 tests,
  no public item. Unverified: whether `log.events()` holds the whole session or a window. Not in S5: the path is
  unreachable under serve and the engine is not an S5 crate. It belongs with the step that gives serve flow sets.
- **Option C, a writer on each fact** (`Fact.writer`). Cost: a public field in `ns-core` (`action.rs:258`), a
  column and migration in `ns-memory-sqlite`, and the engine. Persisted, so hard to reverse. Rejected.

## 4. Design by area
**A bot's flow lookup (`tenant.rs`, S5a).**
- `BOT_DIR = "bots"`; `bot_flow_root(root, id)` is `root/bots/<id>`. Ids are checked by `valid_library_name`
  before any join (`tenant.rs:330`).
- `resolve_library` (`tenant.rs:590`) takes `own: Option<&Path>`. For a named flow it loads from `own` first. A
  flow that is there and does not load or validate is refused naming the bot; one that is not there falls back
  to `root`. The implicit bot and the admin's overlay path pass `None`.
- `resolve_own_flows` (`:723-780`) and `TenantError::CompanyFlows` go in S5b with their last caller.

**Flows tab and test chat (S5b, S5c).**
- `flow_root` reads `?bot=`: 400 for `?company=`, for a bad id and for a `config.toml` that does not parse; 404
  when `[[bots]]` does not list the id. No folder is created for an unknown bot.
- The "now runs N flows" warning (`flows.rs:186-203`) goes with the rule it announced. A bot save's note says
  whether the bot's `flow` names the saved flow, and when a shared flow of that name exists, that the bot's own
  now stands in for it.
- The test chat's model is `config.toml`'s for every bot (`model_config(root)`); `rest_flow(root, bot)` is the
  bot's `rest_flow`, else `[library] rest_flow`. `company_config` and `company_flow_root` go.
- The shell's picker lists "Shared library" and every bot, and selects nothing by itself: no `?bot=` is the
  shared library.

**Safe writes (S5d).** `document::write` (`document.rs:197-203`) stops removing `config.toml` before the rename:
a kill in between leaves no config, and `main.rs:34` reads a missing file as empty, so serve would start on
defaults. `std::fs::rename` replaces an existing file on Windows (std docs; the existing test
`writing_replaces_the_file_and_leaves_no_temporary_behind` checks it on this PC). `Admin` gets
`saving: std::sync::Mutex<()>`, held from `document::read` to `document::write` in every save; the handlers are
sync and nothing awaits inside. A poisoned lock is taken with `PoisonError::into_inner`, not unwrapped.

**Settings (S5d-S5g).**
- `save_settings` without a bot writes `config.toml`; `SaveRequest.company`, `company_path`, `company_ids`,
  `add_company`, `shared_with_many`, `env_suffix`, `CompanySummary`, `emitter_model`, `reachable_by` and
  `missing_values` go (`mod.rs:288-290, 332-414, 428-432, 706-719, 795-857, 957-962`). `refuse_rename` stays.
- `GroupRequest`, `save_group` and `/api/state.groups` go (`mod.rs:292-301, 459-463, 531-577`).
- `library::list(root, base)` names the bots that use an entry, by `load_bots`' own rule: a bot's `persona`, else
  `[library] persona` when it sets neither persona field; `overridden_by` when it also writes `persona_text`.
- `variables_named(base)`; `company_provider_keys` (`schema.rs:1222-1265`) goes.

**The overlay loader (`tenant.rs`, S5e).** Deleted, about 250 lines: `PROCESS_OWNED` (`:65-93`), `load_one`
(`:250-261`), `load_overlay` (`:263-296`), `names_a_library_persona` (`:838-841`), `overlay` (`:851-890`), `holds`
(`:892-902`), `merge` (`:904-919`), the overlay argument of `resolve_datastore` and `datastore_of` (`:520-572`; the
section extraction stays), and `TenantError::{Missing, Malformed, ProcessOwned}` with their Display arms.

**Bots in the admin (S5h-S5k).**
- `schema.rs` (S5h): `Owner { Config, Bot }` replaces `{ Process, Company }`; `Shown { Always, Bots, NoBots }`
  replaces `{ Always, Companies, NoCompany }`. Sections:
  - new, `Bot`, `Shown::Bots`: Persona (`persona`, `persona_text`), Modules (`modules`), Flows (`flow`,
    `rest_flow`), Reach (`whatsapp_numbers`, `web`);
  - `NoBots`: today's Persona, Modules, Shared flow and Rest flow sections (they are the one bot's);
  - new, `Config`, `Shown::Bots`: "What a bot takes when it leaves a field out" (`library.persona`,
    `persona.text`, `library.modules`, `library.flow`, `library.rest_flow`);
  - `Always`: Model (`PROCESS_MODEL`), Database, and every other section;
  - deleted: the company Model section (`:204-253`), "The model every company inherits" and "The persona every
    company inherits" (`:745-769`), "This company" (`:822-848`).
- `document.rs` (S5i): `set_bot(doc, id, key, Setting)` and `add_bot(doc, id)` on the `[[bots]]` array of tables.
  An inline `bots = [{..}]` is refused with a message, not rewritten. `Setting::Unset` removes the key.
- Writes (S5i): `POST /api/bot {id}`; `POST /api/settings {bot, values}` takes `Owner::Bot` fields only, and
  without `bot` it takes `Owner::Config` fields only. Every save passes `would_start`.
  - **`modules` has three states.** For a bot, JSON `null` removes the key (the bot takes `[library] modules`)
    and an array, empty included, is written (`modules = []` is "none", `config.rs:118`). `to_setting`'s "empty
    list removes" (`mod.rs:1031-1033`) stays for `Config` fields. The page puts a "its own list" switch over the
    ticks; off sends `null`.
- Reads (S5j): `/api/state.bots` has one object per `[[bots]]` entry: `id`, `values` (all seven keys as written,
  read from the document, absent keys absent), `reach`, `problem`. The form is filled from `values`, because
  `collect()` sends every field of a section (`settings.js:184-199`) and an empty one removes its key
  (`mod.rs:1000`). A bot keeps its row when the set does not load; `load_bots`' error goes on the row it names,
  or page-wide for `Base`.
- The shared-auth warning counts **web** bots: serve refuses two or more of them under `serve.auth = "shared"`
  (`factory.rs:192`), not two bots.
- The page hides `whatsapp.phone_number_id` while bots are listed (`fieldShown`, `settings.js:220`).

**Algorithms.** All glue: linear scans over a handful of bots and a config of a few hundred lines. No hot path, no
benchmark.

**Invariants kept.**
- Every save must load: every write goes through `would_start` before `document::write` (`mod.rs:779-786`).
- One save is one write, serialized by the save lock; the first-bot add moves the WhatsApp number in the same
  document. `config.toml` is never absent during a save.
- The allowlist is `(owner, path)`: a bot save cannot set a company key, and the reverse.
- A save sends back what the page was given: saving one bot section changes no other key of that bot.
- A secret never reaches the config or the browser; loopback and the per-run token are untouched.
- A bot id is checked before it becomes a path segment.

## 5. Tests (each deletion or assertion edit needs the owner's yes). Tags are the commit that makes the change.
**Deleted, each testing only deleted code (37):**
- [S5b] `tenant.rs`: `:1123` `a_company_with_two_flows_does_not_start_yet`; `:1140`
  `a_disabled_flow_does_not_count`; `:1154` `a_shared_flow_and_an_own_flow_are_refused_together` (the three
  folder rules, gone with `resolve_own_flows`); `:1171` `a_company_config_without_its_library`.
- [S5b] `admin/mod.rs:1243` `a_switched_off_flow_does_not_count_in_the_save_warning` (the warning is gone).
- [S5d] `admin/mod.rs`: `:2217` `a_group_is_stored_on_the_company_and_read_back`; `:2296`
  `a_group_name_cannot_walk_out_of_its_table`.
- [S5e] `tenant.rs`: `:1448` `an_absent_overlay_key_keeps_the_base_value`; `:1472`
  `a_missing_tenant_overlay_is_refused_by_name`; `:1485` `a_malformed_tenant_overlay_is_refused_by_name`; `:1508`
  `an_overlay_naming_a_process_owned_key_is_refused`; `:1535` `an_overlay_naming_serve_token_env_is_refused`;
  `:1558` `an_overlay_naming_the_shard_cap_is_refused`; `:1628` `the_tenant_overlay_wins_over_the_base_datastore`;
  `:1658` `a_datastore_only_in_one_overlay_reaches_that_company_alone`. Bot counterparts exist since S3
  (`a_bot_field_left_out_takes_config_toml_s_value`, `an_unknown_bot_key_is_refused`).
- [S5e] `admin/mod.rs` (14): `:1649` `a_company_save_is_judged_merged_with_the_base`; `:1682`
  `a_new_company_gets_its_own_store_and_its_own_key_variable`; `:1719`
  `a_company_id_that_could_not_be_a_session_segment_is_refused`; `:1804` `a_key_two_companies_reference_says_so`;
  `:1834` `removing_a_key_two_companies_reference_is_refused_naming_both` (its fixture is `tenants/`; the check
  it covers stays compiled until S5g but can no longer fire); `:1877`
  `a_company_can_be_given_its_own_model_and_its_own_key`; `:1936`
  `under_jwt_a_company_s_signing_key_counts_and_reaches_it`; `:2022` `each_file_takes_only_its_owner_s_fields`;
  `:2055` `a_second_company_under_shared_is_warned_about`; `:2156`
  `a_company_without_its_own_model_shows_the_process_one_as_inherited`; `:2186`
  `a_company_whose_overlay_the_loader_refuses_says_so`; `:2445`
  `a_company_whose_overlay_does_not_parse_still_has_a_row`; `:2477`
  `a_company_that_names_only_a_provider_is_not_called_inherited`; `:2809`
  `the_test_chat_line_does_not_make_a_company_key_shared`. Six have a bot counterpart in the [S5i] and [S5j] new
  tests.
- [S5g] `admin/schema.rs`: `:1504` `a_company_without_its_own_provider_references_no_key`; `:1521`
  `a_company_that_picks_its_provider_in_the_model_prefix_still_names_a_key`; `:1556`
  `a_company_with_its_own_key_is_a_reference_of_its_own`.
- [S5g] `admin/secrets.rs`: `:462` `a_key_two_companies_reference_is_marked_shared_and_names_both`; `:487`
  `a_key_the_process_and_a_company_share_is_shared_too`; `:518` `one_company_naming_a_key_twice_is_not_shared`.
- [S5h] `admin/schema.rs`: `:1347` `no_company_field_is_one_the_loader_would_refuse`; `:1365`
  `the_ui4_fields_have_the_loader_s_owner`.

**Assertion edits (15 tests):**
- [S5a] `tenant.rs:1088` `a_company_runs_the_one_flow_in_its_own_folder` → `a_bot_s_flow_is_found_in_its_own_folder`:
  the fixture is two `[[bots]]`, `acme` with `flow = "orders"` and versions 1 and 2 in `bots/acme/flows/`. The two
  assertions keep their text (`acme` runs `orders` v2, `beta` runs none) but now mean "named and found there",
  not "the only one there". **It changes meaning on purpose** (decision 0.4).
- [S5b] `mod.rs:1285` `each_company_saves_and_lists_its_own_flows` → `each_bot_...`: the file path
  `tenants/<id>/flows/orders/1.json` → `bots/<id>/flows/orders/1.json`.
- [S5b] `mod.rs:1354` `flows_of_an_unknown_company_are_refused` → `..._bot_...`: `!tenants/nobody` → `!bots/nobody`.
- [S5b] `mod.rs:1380` `sample_flows_load_into_the_company` → `..._the_bot`: the three paths move to `bots/`.
- [S5b] `mod.rs:2087` `a_company_with_two_flows_can_still_save_its_settings` →
  `a_bot_with_two_flows_in_its_folder_saves_and_still_loads`: the save is a `config.toml` save, read back from
  `config.toml`. The `summaries[0].problem` assertion ("names the two flows") is replaced by its opposite, which
  is the new rule: `tenant::load_bots` on the saved file is `Ok`. No row shows a problem for two flows any more.
- [S5b] `try_chat.rs:997` `the_test_chat_model_is_the_company_s` → `the_test_chat_model_is_config_toml_s`: the
  `acme-model` assertion goes; the `base-model` one stays.
- [S5c] `mod.rs:1409` `the_shell_carries_the_flows_tab_and_the_company_picker` → `..._the_bot_picker`:
  `id="shell-company"` → `id="shell-bot"`, `query.set("company", id)` → `query.set("bot", id)`.
- [S5e] `mod.rs:1976` `a_bot_field_saves_to_the_company_file_or_without_one_to_config` →
  `a_bot_tab_field_saves_to_config_toml`: the company-file half is removed.
- [S5e] `mod.rs:2575` `the_datastore_keys_are_labelled_as_used`: the overlay half (`companies == ["acme"]`) is
  removed; [S5g] removes `search["process"] == true`.
- [S5e] `mod.rs:2708` `router_pointer_and_recall_save_to_the_company_file_and_models_does_not` →
  `router_pointer_and_recall_save_to_config_toml`: the values are asserted in `config.toml`; the two refusals
  ("models in a company file", "config.toml does not take a company's field") are removed.
- [S5g] `schema.rs:1484` `every_reference_carries_its_path_and_its_owner` → `every_reference_carries_its_path`:
  the two `company` assertions are removed.
- [S5g] `mod.rs:2780` `the_keys_list_the_test_chat_classifier_key`: `jev["shared"] == false` is removed.
- [S5h] `schema.rs:1333` `only_a_listed_path_may_be_written`: owners become `Config` and `Bot`; the two "a company
  must never set" lines become "a bot entry cannot set `serve.listen` or `http.listen`".
- [S5h] `schema.rs:1400` `the_fields_the_page_dropped_are_not_writable`: the loop runs over `Config` and `Bot`;
  `library.rest_flow` is asserted on `Config`, and `rest_flow` on `Bot`.
- [S5h] `mod.rs:2504` `a_company_cannot_be_renamed_and_the_refusal_says_why` → `a_bot_cannot_be_renamed_...`: the
  route is `/api/bot/rename`; "store file" → "learned" (a bot has learned files, not a store);
  `field_of(Owner::Company, "id")` → `field_of(Owner::Bot, "id")`. `refuse_rename` is kept, not recreated.

**Fixture or identifier only, assertions unchanged:**
- [S5b] `?company=acme` → `?bot=acme` and a `[[bots]]` fixture in place of `tenants/acme.toml`:
  `mod.rs:1210`; `flows.rs:877, 899` and the helper `company()` (`:871`); `try_chat.rs:1484, 1536, 1593,
  1637, 1672, 1825, 1855, 1933` and the helpers `company_with_samples` (`:1464`), `company_with_a_loop` (`:1754`).
  These bodies were not read in full: if one asserts a `tenants/` path or the word "company", stop and report.
- [S5d] `mod.rs:2331` `a_shared_persona_reports_every_company_it_reaches` and `library.rs:241`
  `an_entry_names_every_company_that_uses_it`: bots `acme` and `beta` in `config.toml`; the lists stay the same.
  The four `Admin { .. }` test helpers gain the lock field (`mod.rs:1081`, `flows.rs:614`, `try_chat.rs:1018, 1473`).
- [S5g] `schema.rs:1417, 1441, 1449, 1539, 1573` (the `&[]` argument goes); the `secrets.rs` helper `wanted()`.
- [S5h] `schema.rs:1410` `a_choice_field_offers_the_values_the_config_accepts`: `Owner::Process` → `Owner::Config`.
- [S5i] `mod.rs:1102`: `/api/company` in the path list → `/api/bot`.
- [S5l] `TENANT_DIR` → `LEGACY_TENANT_DIR` in `mod.rs:1552-1554` and `recall_eval.rs:5348`; test names.
- Not read: `mod.rs:1455` `a_key_the_page_does_not_own_is_refused` and `:2528`
  `a_key_nothing_references_is_in_the_vault_and_not_in_the_form`. If either asserts the "while companies exist"
  wording or a `shared`/`companies` field, that is one more assertion edit: stop and ask.

**New:**
- [S5a] `tenant.rs`: `a_bot_s_own_flow_beats_the_shared_one_of_that_name`;
  `a_flow_not_in_the_bot_s_folder_is_read_from_the_library`; `a_broken_flow_in_the_bot_s_folder_is_refused_not_skipped`;
  `flows_a_bot_does_not_name_change_nothing` (three flows in the folder, no `flow`: loads, runs none);
  `the_implicit_bot_reads_no_own_folder`.
- [S5b] `mod.rs`: `a_request_naming_a_company_is_refused` (`?company=acme` on `/api/flows` and `/api/try/seed` is
  400 and writes nothing); `a_bot_named_in_no_bots_entry_has_no_flow_folder` (`?bot=local` without `[[bots]]` is
  404); `the_state_lists_bots_as_objects_with_an_id`; `flows.rs`:
  `a_bot_flow_that_stands_in_for_a_shared_one_says_so`; `try_chat.rs`: `a_bot_s_rest_flow_beats_the_library_s`.
- [S5c] `mod.rs`: `the_shell_and_the_editor_ask_for_a_bot` (`SHELL` holds "Shared library"; `SHELL` and the
  served `flows.js` hold none of `?company=`, `get("company")`, `state.companies`, `switchCompany`).
- [S5d] `document.rs`: `a_write_never_leaves_the_file_missing` (the target exists at every step: write over an
  existing file, then read it); `mod.rs`: `two_saves_at_once_both_land` (two threads, two keys, both in the file).
- [S5f] `mod.rs`: `the_settings_script_reads_no_company` (`SETTINGS_JS` holds none of `state.companies`,
  `state.summaries`, `/api/company`, `switchCompany`).
- [S5h] `schema.rs`: `every_bot_field_is_a_key_a_bots_entry_accepts` (each `Owner::Bot` path parses in a `[[bots]]`
  entry; catches a field `deny_unknown_fields` would refuse at every save).
- [S5i] `document.rs`: `a_bot_key_is_set_in_its_own_entry_and_nothing_else_moves` (two bots, comments kept);
  `clearing_a_bot_key_removes_it`; `adding_a_bot_appends_an_entry_that_parses` (a file with no `[[bots]]`, ending
  in a `[section]`); `an_inline_bots_array_is_refused_not_rewritten`; `an_unknown_bot_is_refused`.
- [S5i] `mod.rs`: `a_new_bot_is_a_bots_entry_and_a_taken_id_is_refused` (also ignoring case);
  `a_bot_id_that_is_not_a_file_name_is_refused`; `the_first_bot_takes_the_whatsapp_number_in_the_same_write`;
  `adding_the_first_bot_says_what_it_leaves_behind` (tokens, sessions and `learned.toml` for another id; only
  `learned.toml` for `local`); `a_bot_field_saves_into_its_entry_and_a_company_field_is_refused_there` (and the
  reverse); `a_bot_save_that_would_not_load_changes_nothing` (a persona the library lacks);
  `a_bot_s_empty_module_list_is_written_and_null_removes_it`.
- [S5j] `mod.rs`: `a_bot_s_row_carries_every_key_as_written`; `posting_a_row_s_values_back_changes_nothing` (each
  section's fields posted back as the page would; the file is byte-equal);
  `saving_one_bot_section_keeps_the_bot_s_other_keys` (save Flows; `persona_text` and `modules = []` stay);
  `a_bot_the_loader_refuses_says_so_on_its_row`; `two_web_bots_under_shared_are_warned_about_and_one_is_not` (two
  bots, one `web = false`: no warning); `a_tenants_folder_is_reported_not_read`.
- [S5k] `mod.rs`: `the_settings_script_edits_bots` (`SETTINGS_JS` holds `/api/bot`, `state.bots`, and the
  "its own list" switch's `null`).
- The page's scripts get `node --check` in `verify` already (`scripts/verify.mjs:111-114`); the inline script in
  `index.html` does not. S5c, S5f and S5k also end with a manual check, written in each commit below.

## 6. Commits, in order. Each passes `node scripts/verify.mjs` and ends on a commit.
Cargo gates use `--target-dir ../t-s5 -j 8`; `verify` builds in its own `target/verify`. Check once for a running
`cargo` or `rustc` before the first build. Pre-read counts are lines read before the first edit; tests are read one
at a time while editing, and whole-item deletions are done by name without reading. Line numbers move after each
commit: find items by name. `verify` runs clippy with `-D warnings`, so nothing may be left without a non-test
caller at a commit: each item below is deleted in the commit that removes its last caller. Each commit also
updates plan §8 and `docs/plans/README.md`. Each section below is that run's `Start here` block.

**S5a: a bot's flow is looked up in its own folder first.** Net about +90. Pre-read about 260 lines.
- Read: `tenant.rs:298-408, 590-600, 664-698, 935-956, 1078-1122`.
- Steps: `BOT_DIR`, `bot_flow_root`; `resolve_library(.., own)`; the listed-bot loop passes its folder, the
  implicit bot and `load_overlay` pass `None`.
- Tests: section 5 [S5a]. Docs: `flows-spec.md:17-27`.
- Gate: `cargo test -p ns-app tenant::`, then `cargo test -p ns-app`.
- Catches: a bot started on another bot's flow; a broken own flow silently replaced by the shared one.

**S5b: the Flows routes and the test chat take `?bot=`.** Net about -200. Pre-read about 400 lines.
- Read: `admin/mod.rs:240-264, 437-468, 1231-1241`; `flows.rs:10-95, 126-135, 183-207, 868-875`;
  `try_chat.rs:180-200, 233-263, 775-803, 945-958, 1464-1471, 1754-1764`; `tenant.rs:723-810`.
- Steps: `flow_root` (400 for `?company=`); `flows.rs` (`bot`, the new save note, the warning removed);
  `model_config`, `rest_flow`, `route`; `/api/state` gains `bots: [{id}]`; delete `company_config`,
  `company_flow_root`, `resolve_own_flows`, `TenantError::CompanyFlows`; `load_one` stops reading flow folders.
- Tests: section 5 [S5b]. Docs: `flows-spec.md:142-146`.
- Gate: `cargo test -p ns-app admin::`, then `cargo test -p ns-app`.
- Catches: a flow saved under an unknown bot or into the shared library by an old page; the test chat on the
  wrong set or rest flow.
- Known gap for one commit: the page still sends `?company=` and now gets 400 with a company chosen.

**S5c: the shell's picker and the editor name a bot.** Net about 0. Pre-read about 250 lines.
- Read: `ui/index.html:136-256`; the 60 `flows.js` lines naming a company (grep); `mod.rs:1409-1424`.
- Steps: the picker reads `state.bots[].id`, has a "Shared library" entry and no auto-select; `?bot=`;
  `switchBot`; labels and the map mode say bot.
- Tests: section 5 [S5c]. Manual: `ns-app admin` in a scratch folder with two `[[bots]]`; the picker lists
  "Shared library" and both; a saved flow lands in `bots/<id>/flows/`, and in `flows/` for the library.
- Gate: `cargo test -p ns-app admin::`. Catches: a shell that still asks for a company; a library nobody can open.

**S5d: library entries name bots; the group routes go; saves cannot lose the file or each other.** Net about -150.
Pre-read about 300 lines.
- Read: `library.rs:56-185, 241-283`; `mod.rs:90-97, 292-301, 459-463, 493-504, 531-577`; `document.rs:184-204,
  322-342`.
- Steps: `library::list(root, base)`; delete the group routes; `document::write` without the `remove_file`; the
  save lock around read-edit-write in `save_settings`.
- Tests: section 5 [S5d]. Gate: `cargo test -p ns-app admin::`.
- Catches: a persona edit reaching a bot the page did not name; a save that leaves no `config.toml`; a lost save.
- If the rename does not replace the file on this PC, stop and report: do not put the `remove_file` back.

**S5e: the admin reads and writes `config.toml` only; the overlay loader is deleted.** Net about -1,050.
Pre-read about 350 lines.
- Read: `mod.rs:279-285, 316-330, 437-468, 582-704, 721-791, 965-977`; `tenant.rs:520-572`.
- Steps: delete the section 4 lists by name (`mod.rs` items, then `tenant.rs` items and variants, then the test
  helper `tenants()`, `tenant.rs:936-945`); `survey` reads the base only and passes `&[]` to `variables_named`;
  `would_start(doc)`; `save_settings` takes both owners into `config.toml`. **`remove_secret` keeps its
  `owners_referencing` check** (`mod.rs:897`, its only non-test caller) until S5g. `/api/state` sends
  `companies: []`, `summaries: []`, `company: {values: {}}` until S5g, so the page stays in its no-company mode.
- Comments: `main.rs:94-96`; `tenant.rs:11, 16-21, 306-307, 507-509`; `schema.rs:534-535, 896`; `config.rs:84`;
  `admin/mod.rs:91`.
- Tests: section 5 [S5e] (22 deletions by name, 3 edits).
- Gate: `cargo test -p ns-app`. Catches: a write under `tenants/`; a save judged against a file that is gone.

**S5f: the settings page forgets companies.** Net about -130 (JS). Pre-read about 300 lines of `settings.js`.
- Read: `settings.js:9-14, 64-110, 203-232, 313-335, 531-660`, and `render` (`:817-828`).
- Steps: remove `company`, `target`, `whoseNote`, `sharedWithMany`, `companiesSection`, `sharingNote`,
  `unusedUnderShared` and the `companyId` parameters; `sectionsOn` shows `always` and `nocompany` sections.
- Tests: section 5 [S5f]. Manual: every tab draws and saves; the Keys tab lists each key once.
- Gate: `cargo test -p ns-app admin::`. Catches: a page that reads a field S5g removes.

**S5g: keys without companies.** Net about -330. Pre-read about 350 lines.
- Read: `schema.rs:1026-1220`; `secrets.rs:40-95, 173-180, 196-295`; `mod.rs` `remove_secret`.
- Steps: `variables_named(base)`; delete `company_provider_keys`, `Reference.company`,
  `SecretStatus.{companies, process, shared}`, `owners_referencing` with the check that calls it; drop the three
  placeholders from S5e; the `.env` header no longer names `tenants/*.toml` (`secrets.rs:175`; if a test asserts
  that line, stop and ask).
- Tests: section 5 [S5g]. Gate: `cargo test -p ns-app admin::`.
- Catches: a key the config names missing from the Keys tab.

**S5h: the schema knows bots.** Net about +60. Pre-read about 260 lines.
- Read: `schema.rs:42-150, 1333-1416` and the section titles (grep `title:`); `mod.rs` `save_settings` as S5e left
  it, and `refuse_rename` (`:940-956`).
- Steps: `Owner { Config, Bot }` (the owner argument of `field()` goes, one line per call; `bot_field()` for the
  new ones); `Shown { Always, Bots, NoBots }`; the section table of section 4; `save_settings` takes `Config`
  fields; the route becomes `/api/bot/rename` with the bot wording; `sectionsOn` in `settings.js` reads `nobots`
  where it read `nocompany` (one line), so the page keeps drawing.
- Tests: section 5 [S5h]. Gate: `cargo test -p ns-app admin::`.
- Catches: a bot field the loader refuses; a company key offered on a bot.

**S5i: bots are written.** Net about +280. Pre-read about 330 lines.
- Read: `document.rs:71-165`; `mod.rs` `save_settings`, `to_setting` (`:996-1040`) and `route`;
  `tenant.rs:308-327, 423-472`.
- Steps, in order: `document::{set_bot, add_bot}`; `/api/settings {bot}` with the three-state `modules`;
  `/api/bot` with the number move and the `warning`. Each function lands with its route, so none is unused.
- Tests: section 5 [S5i].
- Gate: `cargo test -p ns-app admin::`, then `cargo test -p ns-app`.
- Catches: a bot save that rewrites another bot or drops a comment; a company key written into a bot entry; a
  first bot that leaves the config unloadable; `modules = []` turned into "inherit".

**S5j: bots are read.** Net about +200. Pre-read about 220 lines.
- Read: `mod.rs` `survey` and `state` as S5e left them, and `values_of` (`:978-995`); `tenant.rs:106-184`;
  `factory.rs:185-195`.
- Steps: the rows (`values` from the document, `reach`, `problem`); `legacy`; the web-bot warning.
- Tests: section 5 [S5j]. Gate: `cargo test -p ns-app admin::`.
- Catches: a form that would erase a key it was not shown; a warning for a bot serve would accept.

**S5k: the bot list and the bot form on the page.** Net about +150 (JS). Pre-read about 250 lines.
- Read: `settings.js` `collect`, `control`, `sectionsOn`, `sectionForm`, `saveValues`, `personaSection`, `botTab`,
  `advancedTab`, `render`, as S5f left them.
- Steps: the bot table and "Add bot" on the Bot tab (confirm on the first bot, `local` offered); a section owned
  by `bot` is filled from the chosen row's `values` and saves with its id; the "its own list" switch;
  `sectionsOn` uses `state.bots.length`; the legacy banner; `fieldShown` hides `whatsapp.phone_number_id`.
- Tests: section 5 [S5k]. Manual: add two bots, give each a persona and a number, set one bot's modules to none,
  save its Flows section, check `config.toml` kept every other key, restart `ns-app serve` and read the startup
  lines for both.
- Gate: `cargo test -p ns-app admin::`.

**S5l: tenant becomes bot in the app; docs.** Net about 0. Pre-read about 150 lines.
- Read: `tenant.rs:106-246`; `clients.rs:1-90`; `try_chat.rs:303-310`; `factory.rs:645-652`;
  `connecting-clients.md:86-96`.
- Steps: `git mv`; the decision 0.11 renames by grep, `cargo check -p ns-app --tests` after each; the
  `try_chat.rs:307` comment; the `clients.rs:68` message; the forgetting text and comment (section 3, option A).
- Docs: `README.md`, `connecting-clients.md`, `flows-spec.md`, `config.example.toml`, the module docs of
  `admin/mod.rs`, `schema.rs:42-49` and `bots.rs`.
- Gate: `cargo test -p ns-app`. Catches: a missed call site; a Display string a test asserts.

## 7. Risks and unverified points
- **Size.** Twelve commits, and S5 is about three times the plan's estimate. S5b and S5e are the heavy runs.
- **The page is still thinly tested.** Three string tests and `node --check` catch a leftover name or a syntax
  error, not a wrong form. The inline script of `index.html` gets neither `node --check` nor a run.
- **Security paths touched:** the save allowlist (owners change in S5h); the flow folder path built from `?bot=`
  (S5b); the key removal check (S5g); the config write (S5d). The token, loopback and secret handling are not.
- **Behaviour change under serve:** from S5a a bot's named flow is read from `bots/<id>/flows/` when it is there.
  No such folder exists in any fixture or example today (grep), so nothing changes until someone saves one.
- **First-bot add is one-way from the page** (decision 0.3): the page confirms and the reply says what is left.
- **The untracked `tenants/` in this checkout** stays as it is. Its flows are not moved to `bots/`; the banner says
  what to do. Old data need not survive (plan §2).
- **Not checked:**
  - where `toml_edit` renders a pushed `[[bots]]` table when the document ends in another table
    (`adding_a_bot_appends_an_entry_that_parses` covers it);
  - whether `nsdatastore::DatastoreConfig::from_text_if_present` accepts a whole config text; S5e therefore keeps
    the section extraction in `datastore_of`'s place;
  - `std::fs::rename` over an existing file on this PC (std documents it; the S5d run finds out first);
  - whether `secrets::write` (`secrets.rs:173`) has the same remove-then-rename gap; S5 does not change it;
  - the bodies of the eight `try_chat.rs` set-mode tests and the two `mod.rs` tests named in section 5;
  - that each bot's event log keeps values `forget_all` purged (section 3);
  - the addition estimates in section 1.
- Nothing was compiled.
