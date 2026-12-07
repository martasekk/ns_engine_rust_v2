# S3 spec: `[[bots]]` replaces `tenants/` (single-company plan, step S3)

**Archived 7 Dec:** built and merged into main; step state is in `../2026-12-06-single-company.md` §8.

State: **built 6 Dec** in four commits (S3b-1 and S3b-2 landed as one; see the step table in `2026-12-06-single-company.md`). Approved by the owner as written, 6 Dec (section 0's five decisions and section 6's test list). Base `main` 3a82056. Line numbers are from HEAD. Read-only research: nothing
compiled or run. Packages: `ns-app`, `ns-datastore`, `ns-evolution`.

## 0. Owner decisions this spec asks for
1. **Five commits, not 2-3** (S3a, S3b-1, S3b-2, S3c, S3d; section 7). Fewer commits would put a builder run at about
   1,100 lines of source read before its first edit.
2. **A third crate, `ns-evolution`, gets two `pub` fields on `PassConfig`** (section 4). Per-bot learning cannot be
   done in app/datastore alone.
3. **The company-overlay helpers stay until S5, used only by `ns-app admin`** (section 5). This is why S3 nets about
   +100 lines, not the plan's -900.
4. **A `tenants/` folder stops startup** rather than being ignored (section 5).
5. **The test removals and assertion edits** in section 6.

## 1. Where the plan is wrong against the code
- **Serve opens one store per engine today.** `build_engine` calls `b.set_memory(Arc::new(crate::models::store(cfg)?))`
  (`factory.rs:482`) for every engine. S3 must open the store once in `serve_shard` and pass the `Arc` in.
- **"Delete `shard_resolver`"** really means folding it into `serve_resolver`. Serve still needs one resolver over every
  bot (`serve.rs:108`).
- **"Delete `shard_datastore_keys`"** would lose the key check that runs before the bind. Engines are built *after* the
  listeners bind (`serve.rs:185-199`). Keep the check as `check_datastore_keys` over the one `[datastore]`.
- **§6 deletes `shared_auth_cannot_serve_more_than_one_tenant`.** Rewrite it instead: one shared token still cannot
  route to two web-enabled bots, so `SharedAuthManyTenants` stays.
- **§6 says the own-flow-folder tests "move to the bot list".** They cannot yet: the admin Flows tab edits only
  `tenants/<id>/flows/` until S5. So bots name a *library* flow (`flow = "..."`) and get no own folder in S3. The 4
  own-folder tests stay on the admin's `load_one` path.
- **§6 leaves out** the datastore assertion edits and the store assertions of `factory_builds_two_tenants...`.
- **`--bot` is assigned to no step.**
  - The terminal needs it in S3, because `one_tenant` refuses two or more (`serve.rs:36-44`).
  - `ns-app evolve` needs it too: it reads only the base config (`cli.rs:255-290`).
- **The evolution pass has store-wide steps:**
  - the fitness write over every scope (`pass.rs:899-904`, `fitness.rs:185`);
  - `consolidate_facts` (`pass.rs:982`);
  - digests (`consolidate.rs:60`);
  - the embeddings backfill (`pass.rs:831`).

  A session filter alone would make each bot's pass overwrite *every* fact's fitness with counts from its own sessions,
  and then demote the other bots' facts (section 4).

## 2. Config schema (`config.toml`)
```toml
[persona]
text = "We are Acme."           # default for every bot
[library]
modules = ["catalogue"]         # default for every bot
[whatsapp]                      # shared account secrets; phone_number_id left out when [[bots]] exists
access_token_env = "WA_TOKEN"
app_secret_env = "WA_APP_SECRET"
session_salt_env = "WA_SALT"

[[bots]]
id = "sales"                    # required; [A-Za-z0-9_-]{1,64}; unique ignoring ASCII case
persona = "sales-voice"         # personas/sales-voice.md
modules = ["catalogue", "checkout"]
flow = "checkout"               # flows/checkout/ in the shared library
whatsapp_numbers = ["1111"]     # Meta phone_number_ids this bot answers (S3c)

[[bots]]
id = "returns"
persona_text = "You handle returns only."
modules = ["orders"]
flow = "returns"
rest_flow = "triage"            # stored; read only by the admin test chat, as today
web = false                     # no web/TCP token may name it (S3c)
whatsapp_numbers = ["2222"]
```
- **Fallback.** A field left out takes config.toml's value:
  - `persona` falls back to `[library] persona`, `persona_text` to `[persona] text`;
  - `flow` and `rest_flow` fall back to `[library]`;
  - `modules`, if given, *replaces* `[library] modules` (`[]` means none);
  - inline `[[http_component]]` entries are shared by every bot;
  - `web` defaults to `true`, `whatsapp_numbers` to `[]`.
- **Persona level.** If the bot sets either persona field, the bot decides, and its `persona_text` beats its `persona`.
  Otherwise the base rule applies as today: inline text beats the reference (`tenant.rs:486-493`).
- **Shared-only sections.** `deny_unknown_fields`, so a bot cannot set `[store]`, `[llm]`, `[memory]`, `[recall]`,
  `[models]`, `[auth]`, `[serve]`, `[http]`, `[datastore]`, `[router]`, `[chat]`, `[engine]` or `[evolution]`. That keeps
  the shared store's encoder and activation unambiguous.
- **No `[[bots]]`, or `bots = []`.** One bot `local` (`main.rs:24`) from config.toml alone, exactly today's
  no-`tenants/` path:
  - `[whatsapp] phone_number_id` is its number;
  - today's `[evolution]` paths;
  - no session filter.
- **With `[[bots]]`, refused:** a non-empty `[whatsapp] phone_number_id`; `whatsapp_numbers` with no `[whatsapp]`
  section; a number claimed twice (naming both bots).
- **Bot choice.** `ns-app [--bot <id>]`, and likewise `ns-app evolve [--bot <id>]`: the default is the first bot, and an
  unknown id is refused, listing the ids. `ns-app token <bot>` is unchanged in shape.

## 3. Identity in S3 (identity crate untouched)
- **JWT: one key set.** `serve_resolver(set)` builds `Hs256Verifier::new(table)` with one row per `web = true` bot.
  `tenant_auth` is called once per row from the one shared `[auth]` (`TenantAuth` is not `Clone`, `jwt.rs:25`).
  - `iss` names the bot until S4. Sessions stay `{iss}/web/{sub}` (`vocabulary.rs:112`), which is `{bot}/web/{sub}`.
  - A token naming a `web = false` bot finds no row and is refused as `UnknownTenant` (verified at `jwt.rs:104-106`).
- **Shared auth.** Exactly one web bot gets `SharedTokenResolver::new(token, bot)`. Two or more web bots are refused
  as `SharedAuthManyTenants`, naming them.
- **No web bots.** In either mode, `Hs256Verifier::new(HashMap::new())`, and no keys are read.
- **WhatsApp.** One `whatsapp::Account` per (bot, number), with `tenant = bot id` and the shared `[whatsapp]` secrets.
  The channel-http struct is unchanged.
- **Naming.** The app passes a bot id wherever identity and the channels still say "tenant". S4 renames it.

## 4. Per-bot learning
- **Paths (S3b-1, so the G1 clash never opens).** With `[[bots]]`, each bot's `learned_path`/`ledger_path` is
  `<stem>.<id>.<ext>` of the `[evolution]` value, for example `learned.sales.toml` and
  `evolution-ledger.sales.json`.
  - Derived even for a single listed bot, so adding a second bot does not move the first one's rules.
  - The implicit `local` bot keeps today's paths.
  - There is no per-bot override, ids are unique ignoring case and contain no `.`, so paths cannot clash. A test pins
    it.
- **Session filter (S3d).** `session_prefix = Some("{id}/")` only when two or more bots are configured. With one bot it
  is `None`, because terminal sessions default to `"cli"` (`cli.rs:87`) and shared-auth ids are client-chosen
  (`resolvers.rs:59-64`). Known gap until S4: with two or more bots, terminal and shared-auth sessions are mined by no
  bot.
- **Store-wide steps (S3d).** `store_wide = true` for the first bot only (and for the single bot).
- **Interim, from S3b-1 until S3d:** two or more bots each run an unfiltered, store-wide pass, into their own files. Do
  not run multi-bot `serve` before S3d.
- **ns-evolution** (`pass.rs:22`, Default at `:100`): add `pub session_prefix: Option<String>` (default `None`) and
  `pub store_wide: bool` (default `true`). Every `PassConfig {` literal in the workspace ends in `..Default::default()`
  (checked), so nothing else breaks. In `run_report` (`pass.rs:742-762`):
  - filter `store.sessions()` ids by prefix *before* `load`;
  - load and chain-verify the other sessions only when `store_wide`;
  - mine, evaluate, grade and run the notes lanes over `own`;
  - note fitness comes from `derive(store, &own, ..)`;
  - fact fitness comes from `derive(store, &own_graded + others, ..).facts`;
  - the fact-fitness write, `consolidate_facts`, `write_session_digests` and the backfill run only when `store_wide`.

  The default config behaves exactly as today.
- **app:** `EvolutionSection` (`config.rs:1672`, manual Default `:1746`) gains `#[serde(skip)] pub session_prefix:
  Option<String>` and `#[serde(skip_deserializing, default = "default_true")] pub store_wide: bool`. `load_bots` sets
  both, and `pass_config` (`config.rs:1770`) copies them. `build_pass` is unchanged.
- **Rejected:** an app-side `MemoryStore` wrapper that filters `sessions()`. The trait has default methods
  (`backfill_embeddings`, `search_turns_hybrid`; `traits.rs:403-611`), and a wrapper that forgot to forward one would
  silently get the default.

## 5. Items (app is a binary, so its items are `pub(crate)`)
- **ns-datastore (S3a).** Covered by the standing permission.
  - Removed: `pub struct TenantId` (`config.rs:78-102`), `pub const TENANT_DIR` (`:52`), `TENANT_MAX`, `fn merge`
    (`:299`), `--tenant` (`bin/ns-datastore.rs:4-8, 34, 55, 66-70, 94, 128, 178-179`), the `lib.rs:37-38` re-exports.
  - Changed:
    - `pub fn from_text(text: &str) -> Result<Self, DatastoreError>`;
    - `pub fn from_text_if_present(text: &str) -> Result<Option<Self>, DatastoreError>`;
    - `pub fn load(config: &Path) -> Result<Self, DatastoreError>`;
    - `fn check(raw)` uses a new private `const DEFAULT_INDEX_PREFIX: &str = "local"` (`:439`), so today's
      no-`tenants/` indexes keep their names.
- **app (S3a).** New `tenant.rs` helper `pub(crate) fn datastore_of(base: &str, overlay: Option<&str>) ->
  Result<Option<nsdatastore::DatastoreConfig>, String>`. It merges the two `[datastore]` tables with `merge` and calls
  `from_text_if_present`.
  - Used by `resolve_datastore` (`tenant.rs:428`) and `admin/mod.rs:960-969`.
  - `admin/mod.rs:2589, 2655` and `config.rs:2363` switch to `from_text`.
- **app (S3b-1).**
  - `config.rs`: `#[derive(Debug, Default, serde::Deserialize)] #[serde(deny_unknown_fields)] pub struct BotSection { pub
    id: String, pub persona: Option<String>, pub persona_text: Option<String>, pub flow: Option<String>, pub rest_flow:
    Option<String>, pub modules: Option<Vec<String>> }`, and `AppConfig` gets `#[serde(default)] pub bots:
    Vec<BotSection>`.
  - `tenant.rs`:
    - `pub(crate) fn load_bots(base_text: &str, root: &Path) -> Result<Vec<TenantConfig>, TenantError>`. It parses the
      base once per bot (`AppConfig` is not `Clone`) and the datastore once (`DatastoreConfig: Clone`);
    - `fn bot_paths(e: &EvolutionSection, id: &str) -> (String, String)`;
    - `pub(crate) fn refuse_legacy_tenants(root: &Path) -> Result<(), TenantError>`;
    - `fn resolve_library(app, keep_inline_persona: bool, root, id)` replaces the two-text form (`:461`). The legacy
      caller computes the flag with today's text sniffing;
    - `TenantError` gains `Bot { bot: String, detail: String }` and `LegacyTenants { path: String }`.
  - Callers: `main.rs:102`, `recall_eval.rs:2708` and the admin's `would_start(None)` (`admin/mod.rs:688`, which
    checks `.resolves()` on each bot) move to `load_bots`. The refusal is called by `main` and `recall_eval`, never by
    `load_bots`, because admin tests save config.toml beside `tenants/`.
- **app (S3b-2).** Deleted:
  - `load_set` (`tenant.rs:320-362`), `load_base` (`:408`), `PROCESS_OWNED` (`:85`), `private_paths`/`normalise`
    (`:110-136`), `holds` (`:772`), `check_private_paths` (`:808`), `check_index_prefixes` (`:830`);
  - `TenantError::{Dir, ProcessOwned, PathClash, IndexPrefixClash}`.

  Kept for the admin, with `// shortcut: company overlays only ns-app admin still reads; the runtime refuses tenants/
  since S3, S5 deletes them`: `TENANT_DIR`, `load_one`, `load_overlay`, `company_config`, `company_flow_root`,
  `resolve_own_flows`, `overlay` (minus the `PROCESS_OWNED` loop), `merge`, `writes_its_own_persona`,
  `names_a_library_persona`, `reads`, `datastore_of`.
- **app (S3c).**
  - `BotSection`: add `pub whatsapp_numbers: Vec<String>` and `#[serde(default = "default_true")] pub web: bool`.
    `WhatsAppSection.phone_number_id` (`config.rs:176`) becomes `#[serde(default)]`.
  - `TenantConfig` (`tenant.rs:97`): add `pub(crate) whatsapp_numbers: Vec<String>` and `pub(crate) web: bool`.
  - `factory.rs`:
    - `Mode::Serve { channel, addr, store: Arc<dyn nscore::MemoryStore> }` (`:36`), which `build_engine` uses (`:482`);
    - `pub(crate) fn serve_resolver(set: &[TenantConfig]) -> Result<Arc<dyn IdentityResolver<Hello>>, StartupError>`
      replaces `serve_resolver(&TenantConfig)` and `shard_resolver` (`:176, :331`);
    - `pub(crate) fn tenant_auth(cfg: &AppConfig, bots: &str) -> Result<TenantAuth, StartupError>` (`:202`);
    - `shard_platforms` keeps its signature and reads the numbers plus `set[0].app.whatsapp` (`:238`);
    - `pub(crate) fn check_datastore_keys(cfg: &AppConfig, secrets: &nsdatastore::Secrets) -> Result<(), StartupError>`
      replaces `shard_datastore_keys` (`:730`).
  - `serve.rs`:
    - `serve_shard` opens `models::store(&set[0].app)` once, before the bind;
    - `pub(crate) fn pick_bot(set: Vec<TenantConfig>, wanted: Option<&str>) -> Result<TenantConfig, String>`, used at
      `main.rs:147`.
  - `cli.rs`:
    - `pub(crate) fn take_bot_flag(args: &[String]) -> Result<(Option<String>, Vec<String>), String>` strips `--bot X`
      before `parse_repl_args`, so its tests stay untouched;
    - `mint_token` (`:431`) refuses a `web = false` bot.
- **S3d.**
  - `ns-evolution`, as in section 4;
  - `cli.rs:255-290` evolve moves into `pub(crate) async fn evolve(bot: &TenantConfig, args: &[String], profile:
    nscore::SchemaProfile) -> i32`, called from `main.rs` after `load_bots`.
- **Public items for approval:**
  - ns-datastore loses `TenantId` and `TENANT_DIR` and changes 3 signatures;
  - ns-evolution gains 2 `pub` fields;
  - no new trait, crate or dependency.
- **Admin gaps until S5:**
  - the company pages still edit `tenants/*.toml`;
  - "add company" creates `tenants/`, which then stops serve and the terminal (`LegacyTenants` names the folder and
    says what to do);
  - the Flows tab with `?company=` edits `tenants/<id>/flows/`, which nothing runs;
  - bots are hand-edited in config.toml, and admin saves keep and validate them.
- **The untracked `tenants/` in this checkout** (`eztrreztg.toml`, with its own store path and key env, plus
  `eztrreztg/flows/`): leave it alone.
  - From S3b-1, serve, the terminal, token and evolve refuse there with: "tenants/ is no longer read: move each company
    into [[bots]] in config.toml (docs/connecting-clients.md), then rename or remove tenants/".
  - Ignoring it silently would serve `local` on a different store and key, and eztrreztg tokens would fail as a bare
    "unknown tenant".
  - `ns-app admin` still starts.

## 6. Tests (each deletion or assertion edit needs the owner's yes)
**Deleted, each testing only deleted code:**
- `tenant.rs`, `check_private_paths`: `two_overlays_sharing_a_store_path_...`, `two_tenants_sharing_a_learned_path_...`
  and `two_tenants_sharing_a_ledger_path_...`. The store is shared on purpose, and learned/ledger paths are unique by
  construction (new test below).
- `tenant.rs`, `PROCESS_OWNED`: `an_overlay_naming_a_process_owned_key_is_refused`,
  `an_overlay_naming_serve_token_env_is_refused` and `an_overlay_naming_the_shard_cap_is_refused`. The admin schema
  keeps process keys out of company files (`schema.rs:1345` stays).
- `tenant.rs`, `check_index_prefixes`: `two_companies_on_one_index_prefix_are_refused_naming_both`.
- `factory.rs`: `the_shard_resolver_reads_every_tenants_keys` (the per-company key table).
- `serve.rs`: `an_empty_tenants_directory_does_not_panic` (the empty-`tenants/` refusal). Replaced by
  `a_tenants_folder_stops_startup_naming_it`.
- `datastore/config.rs`: `a_tenant_file_is_laid_over_the_base`, `the_merge_replaces_arrays_whole_and_merges_tables`,
  `an_overlay_can_bring_the_whole_section` and `a_tenant_id_cannot_leave_the_tenant_folder`. The overlay rule stays
  covered on the app side by the two tests below.

**Assertion edits (meaning kept):**
- `datastore/config.rs`:
  - `the_defaults` (`:764, 777-782`): `"acme"` becomes `"local"` ("the default prefix");
  - `an_optional_reader_gets_none...`: drop the overlay-only case (`:933-937`);
  - `load_reads_the_overlay_beside...`: keep the base read, drop the overlay half (`:1066-1074`).
- `tenant.rs` `the_tenant_overlay_wins_over_the_base_datastore` (beta `"beta"`) and
  `a_datastore_only_in_one_overlay_reaches_that_company_alone` (`"acme"`): both become `"local"`, meaning "an overlay
  that leaves `index_prefix` out gets the default". They now cover `datastore_of`.
- `ns-datastore.rs`:
  - `every_command_parses`: drop `parsed.tenant` (`:300`);
  - `usage_mistakes_are_refused`: drop `"sync --config c.toml"` (`:321`, it now parses);
  - `:322, 330, 332` become `"sync"`, `"sync {CO} --config other"` and `"sync --config"`;
  - add `"sync --tenant acme --config c.toml"` (an unknown flag).
- `factory.rs` `factory_builds_two_tenants_with_different_personas_and_tools` (`:1583-1588`): "each has its own store"
  becomes "both bots share `[store]`". The persona and tool assertions stay.
- `factory.rs` `serve_refuses_a_company_whose_catalogue_keys_are_missing_before_the_bind`: one config; the
  `"\"acme\""` asserts (`:1715, 1719`) go, and the variable asserts stay.
- `factory.rs` `shared_auth_cannot_serve_more_than_one_tenant`: becomes "two web bots under shared auth are refused
  naming both; one web bot plus a WhatsApp-only bot builds".

**Fixture or call-site only (assertions unchanged):**
- Moved to `[[bots]]`/`load_bots`, in `tenant.rs`:
  - the 4 `load_base` flow tests;
  - the persona tests: `a_company_can_use_a_shared_persona...`, `an_inline_persona_beats...`,
    `a_missing_persona...`;
  - the module tests: `modules_from_the_library...`, `a_module_does_not_shadow...`, `a_missing_or_broken_module...`,
    `two_modules_defining_one_tool...`, `a_module_that_registers_nothing...`;
  - `a_library_name_that_would_leave...`, `a_deployment_with_no_tenants_directory...`, `groups_are_stored...` and
    `no_tenants_directory_means_one_tenant...`;
  - the 3 base-datastore tests and `a_datastore_section_that_does_not_check...`.
- Moved to `[[bots]]`/`load_bots`, elsewhere: `serve.rs` `a_tenants_trace_is_named...`; `recall_eval.rs:5351`
  `live_tenant_applies_the_tenant_overlay`; `factory.rs` `serve_fixture` and `whatsapp_fixture`; `with_datastore`,
  which gains `index_prefix = id` so `the_catalogue_tools_search_the_tenants_own_indexes` keeps `acme_products`.
- Switched `load_set` to `load_one`, kept until S5: the 4 own-flow-folder tests (`a_company_runs_the_one_flow...`,
  `a_company_with_two_flows...`, `a_disabled_flow...`, `a_shared_flow_and_an_own_flow...`),
  `an_absent_overlay_key_keeps_the_base_value` and `a_malformed_tenant_overlay_is_refused_by_name`.
- Unchanged: `a_company_config_without_its_library` and `a_missing_tenant_overlay_is_refused_by_name`.
- `factory.rs` call sites:
  - `jwt_auth_with_no_signing_keys...` uses `serve_resolver(&set)`, and the message still names the web bots;
  - both `build_engine_*` serve tests add `store` to the `Mode::Serve` literal;
  - the two WhatsApp number/secret tests use the shared `[whatsapp]` plus numbers.
- ns-datastore: `tools/tests.rs:936` uses `from_text`; `tests/writer_lock.rs` gets `index_prefix = "acme"` in `CONFIG`
  and drops `--tenant acme` (`:28`).
- Untouched: `app/tests/e2e.rs` (its own resolver and stores), every admin test (unverified until compiled), testkit.

**New tests:**
- S3a: `from_text_reads_the_one_section_with_the_default_prefix`.
- S3b-1: `a_tenants_folder_stops_startup_naming_it`, `a_bot_field_left_out_takes_config_toml_s_value`,
  `a_bot_s_inline_persona_beats_its_library_persona`, `an_unknown_bot_key_is_refused`,
  `bot_ids_equal_ignoring_case_are_refused`, `a_bot_id_that_is_not_a_file_name_is_refused`,
  `two_bots_get_their_own_learned_and_ledger_paths` (and `local` keeps today's),
  `admin_saves_config_with_bots_beside_a_tenants_folder`.
- S3c: `serve_builds_every_bot_on_one_store` (a `[store] path` inside a missing folder still builds with a passed-in
  store), `a_web_disabled_bot_has_no_key_row_so_its_token_is_refused`, `each_whatsapp_number_reaches_its_bot`,
  `a_number_on_config_toml_beside_bots_is_refused`, `take_bot_flag_strips_bot_and_its_value`,
  `pick_bot_defaults_to_the_first_and_refuses_an_unknown_id`, `a_token_is_not_minted_for_a_web_disabled_bot`.
- S3d: `a_prefixed_pass_mines_only_its_own_sessions`, `a_pass_that_is_not_store_wide_writes_no_fitness_or_digests`,
  `a_store_wide_prefixed_pass_counts_fact_fitness_over_every_session` (ns-evolution); `one_bot_has_no_session_prefix`
  and `only_the_first_bot_runs_the_store_wide_steps` (app).

## 7. Commits, in order. Each passes `node scripts/verify.mjs`.
Gates use `--target-dir <own> -j 8`, for example `cargo test -p ns-app --target-dir ../t-s3 -j 8 -- tenant::`.
Pre-read counts are lines read before the first edit, by symbol, with tests read one at a time while editing.

**S3a: datastore loses the overlay.** Net about -110. Pre-read about 430 lines.
- Read: `datastore/config.rs` `TenantId`, `section`..`check` (`:356-440`), the test helper (`:735-757`);
  `bin/ns-datastore.rs:52-131`; `writer_lock.rs:11-36`; `tenant.rs` `resolve_datastore`; `admin/mod.rs:956-969`.
- Gates: `cargo test -p ns-datastore`, then `cargo check -p ns-app`.
- Catches: the lock file name or prefix drifting, and admin breakage.

**S3b-1: add `[[bots]]` beside the old loader, then switch callers.** Net about +150. Pre-read about 500 lines.
- Read: `tenant.rs` `TenantConfig`, `TenantError`, `load_set`..`load_base` (`:95-421`), `resolve_library`
  (`:447-578`); `config.rs:1-17, 77-88, 1634-1655, 1720-1750`; `main.rs:94-150`; `recall_eval.rs:2698-2720`;
  `admin/mod.rs:674-696`.
- Nothing is deleted.
- Gate: `cargo test -p ns-app -- tenant:: recall_eval::`.
- Catches: a lost library or persona rule, and an admin save being refused.

**S3b-2: fixtures to `[[bots]]`, then delete the overlay runtime.** Net about -330. Pre-read about 250 lines.
- Read: `tenant.rs:69-136, 739-846`, the test helpers (`:852-895`); `serve.rs:308-373`; `factory.rs:1060-1100`.
- Migrate the tests in section 6 one at a time, then delete.
- If the run nears its stop, commit after the `tenant.rs` tests and do `factory`/`serve`/`recall_eval` next.
- Gate: `cargo test -p ns-app`.
- Catches: a test silently dropped, a leftover `TENANT_DIR` use in the runtime.

**S3c: one store, one key set, numbers to bots, `--bot`.** Net about +150. Pre-read about 430 lines.
- Read: `factory.rs:24-40, 168-351, 476-490, 726-745`; `serve.rs:58-222`; `cli.rs:56-90, 420-480`; `main.rs:125-165`.
- Gate: `cargo test -p ns-app -- factory:: serve:: cli::`.
- Catches: N store handles, a closed bot reachable by token, a number routed to the wrong bot.

**S3d: per-bot learning.** Net about +240 (ns-evolution about +140). Pre-read about 480 lines.
- Read: `pass.rs:20-115, 742-910, 975-1010`; `fitness.rs` `derive` signature; `config.rs:1670-1790`; `cli.rs:250-292`.
- Gates: `cargo test -p ns-evolution`, then `cargo test -p ns-app`.
- Catches: one bot's pass demoting another's facts, and the single-bot path changing.

**Total about +100, against the plan's -900.** The overlay helpers and their tests (about 350 lines) leave with the
admin in S5. The per-bot bindings and learning add about +390.

**Docs** (each commit also updates plan §8 and `docs/plans/README.md`):
- S3a: `config.example.toml:291-308`; the `datastore/config.rs:1-33` doc; `ns-datastore.rs:1-8`.
- S3b-1: `config.example.toml` (a `[[bots]]` example, `:131`); `docs/connecting-clients.md:59-63, 344-349`;
  `README.md`'s `tenants/` lines; `docs/flows-spec.md` (own flows wait for S5).
- S3c: `connecting-clients.md:129, 201, 285` (one key, `iss` = bot, numbers per bot); `config.example.toml:366`.
- S3d: `config.example.toml:169` (derived paths).

**Risks and unverified points:**
- Admin and runtime disagree until S5.
- N idle timers over one SQLite file: the store-wide work runs once, and per-bot grade appends are serialized by
  SQLite.
- Not checked: whether any admin test reaches `load_base` through a path I did not read.
- Nothing was compiled.
