# One company per instance, with several bots

**Date:** 2026-12-06. **State:** researched and drafted 6 Dec; the owner's decisions of 6 Dec are in section 2, and
the plan is rewritten to match; **waiting for the owner** (section 7). Nothing built.
**Owner direction:** 2 Dec, "keep the whole engine for only one company, I will probably rather run multiple
instances" (log of `2026-11-30-architecture-cleanup.md`); 6 Dec, "make the codebase simpler, by expecting only one
tenant, only one company, albeit with multiple bots". **Base:** `main` at `a5daf1e`. **Rules:** `CLAUDE.md`,
`docs/rust-guardrails.md`.

It reverses merged, approved work: the multi-tenant runtime (`app/src/serve.rs`, `app/src/registry/`), the
`tenants/` overlays, the company list in the admin UI (flow switching FS-1), `tenants/<id>/flows/` (flow switching
D1) and the per-company `index_prefix` check (public datastore DS-7). Each step below is its own commit set on its own
branch, passes `node scripts/verify.mjs`, and starts only after the owner approves it.

## 1. Current state (research, 6 Dec; line numbers on `a5daf1e`)

- **The single-company path already exists.** With no `tenants/` folder, `load_set` returns one tenant `local` built
  from `config.toml` (`app/src/tenant.rs:326-333`). The terminal mode builds one engine eagerly and runs one
  `Dispatcher` (`app/src/main.rs:146-181`).
- **`ns-app serve` always takes the multi-tenant path,** even for one company:
  - per-company queues and a wake stream in the hub;
  - the engine built lazily by `TenantRegistry`, evicted when idle, and rebuilt;
  - `ShardSlots` around the dispatcher;
  - a trace folder with `<id>.jsonl` (`serve.rs:57-201`).
- **What exists only for many companies** (rough sizes, code plus tests):

  | Where | What | Size |
  |---|---|---|
  | `app/src/registry/` | lazy build, eviction, quarantine, shard-fatal classification, per-company stats | about 1,580 lines, about 740 of them tests |
  | `app/src/serve.rs` | `serve_shard`, `tenant_builder`, the shard checks | about 200 lines |
  | `app/src/tenant.rs` | overlays, `PROCESS_OWNED`, `check_private_paths`, `check_index_prefixes`, company flow folders | about 600 code, about 500 tests |
  | `app/src/factory.rs` | `shard_resolver`, `shard_platforms` (one number per company), `shard_datastore_keys`, `SharedAuthManyTenants`, `UnknownTenant`, per-company trace names | a few hundred lines |
  | `crates/channel-hub` | `queues.rs`, `tenant.rs` (`TenantChannel`, park on drop), the wake stream | about 350 of 751 lines |
  | `crates/engine/src/dispatch.rs` | `ShardSlots` plus 3 tests in `engine/tests/turn_loop.rs:4150-4216` | about 120 lines |
  | `crates/identity` | the per-company key table in `Hs256Verifier`, `Denied::UnknownTenant` | about 100 lines |
  | `crates/datastore/src/config.rs` | `TENANT_DIR`, `TenantId`, the overlay, `--tenant` on `ns-datastore` | some 100 lines |
  | `app/src/admin/` and its JS | company list, add company, `?company=`, `Owner::Company` | several hundred lines (not measured) |

- **On disk.**
  - The store has no tenant column.
  - Session ids carry the company as their first segment: `{iss}/web/{sub}` (`identity/src/vocabulary.rs:112`) and
    `{tenant}/whatsapp/{hmac}` (`channel-http/src/whatsapp.rs:212-224`).
  - The default datastore `index_prefix` is the company id (`datastore/src/config.rs:439`).
  - Tokens carry it in `iss`.
  - This checkout has an untracked `tenants/eztrreztg.toml` (its own `store.path` and signing key env) and
    `tenants/eztrreztg/flows/`.
- **Bots today.** One company is one bot (flow switching, 2 Dec): a general bot plus flows that Jev switches on. Several
  bots per company was set aside then (`2026-12-02-flow-switching.md:16, 137`).

## 2. Decisions (owner, 6 Dec)

- **"Multiple bots" is (b) and (c):** a company may run several bots, for example one per channel or WhatsApp number,
  each with its own persona and flows, all sharing one company and one store.
- **What a bot is (owner, later on 6 Dec):** "a company could have one bot solely for selling and one only for customer
  returns, separate programs". So a bot is a separate program with its own job, persona, flows and tools, not a flow
  inside one bot.
- **Several bots in one process (owner, later on 6 Dec):** the bots "may share some items, mainly probably customer
  info", so they run in one process over one store, as sections 3 to 6 describe.
- **No compatibility with today's data:** the program is still in testing. Stored sessions, facts, minted tokens and
  datastore indexes may be dropped and rebuilt, so no `company_id` key is kept for old ids.

## 3. Is the shard machinery worth keeping for several bots?

The question was asked on 6 Dec. The answer is mostly no. Each part of today's machinery exists for many *independent*
companies, each with its own store, keys and failures:

| Part | Why it exists | With several bots of one company |
|---|---|---|
| Lazy build and idle eviction (`registry/`) | hundreds of companies, most idle, too many engines to build up front | a handful of bots, known in `config.toml`: build them all at startup, and fail fast on a bad config |
| Quarantine with backoff | one broken company must not take down the others | a broken bot is a config error in your own file: refuse to start, fix it, restart |
| Shard-fatal classification of store errors | one company's store can fail alone | one shared store fails for every bot at once: end the process |
| Per-company keys, private-path and index-prefix checks | companies must not read each other's data | the bots *share* the store, the index and the keys on purpose |
| Per-company stats and report | billing and health per company | optional: a per-bot turn counter if wanted (`CountedChannel` already counts) |
| `ShardSlots`, one concurrency cap across dispatchers | cap model calls across companies | **keep**: each bot still gets its own `Dispatcher`, and one cap across them bounds spend and provider rate limits. About 40 lines |
| Per-key inbound queues in the hub | route each message to its company's engine | **keep the keying**, by bot: queues made at startup, one per bot, with no wake stream and no park on drop |

So the multi-company runtime (`registry/`, the overlay merge, the private-path and per-company key machinery) goes. The
routing key stays, renamed from tenant to bot, and the shared slot cap stays.

## 4. Shape after the change

- **`config.toml`** holds everything shared: `[store]`, `[llm]`, `[auth]`, `[datastore]`, `[evolution]`, `[http]`.
- **A bot** is an entry in a `[[bots]]` list, which replaces `tenants/<id>.toml`. Each bot has:
  - `id`;
  - `persona`;
  - its flows folder and `rest_flow`;
  - optionally its module or tool set;
  - its bindings: WhatsApp `phone_number_id`s, and whether web tokens may name it.
- **Ingress picks the bot.**
  - The resolver returns `(bot, session)` where it returns `(tenant, session)` today.
  - Web and TCP: a `bot` claim in the token (`iss` becomes the company's one issuer).
  - WhatsApp: the `phone_number_id` the message came in on.
  - Session ids become `{bot}/{channel}/{subject}`.
- **Customer info is shared across bots.** Facts are scoped by customer, not by bot. Today `serve` scopes facts by
  the whole session id (`factory.rs:587-591`). The new scope drops the bot segment, giving `{channel}/{subject}`.
  - What the returns bot learns about a customer (name, address, order number), the sales bot sees on its next turn
    with that customer.
  - Each bot keeps its own conversation history, because events stay per session.
  - Linking one person across channels (their web login and their WhatsApp number) is not in this plan.
- **`serve`** builds every bot's engine at startup over one shared `Arc<SqliteStore>`, and runs one `Dispatcher` per bot
  on its hub queue, all behind one `ShardSlots`.
- **The terminal** runs one bot, picked with `--bot <id>`; the first bot is the default.
- **The admin UI** shows the company's settings once, and lists the bots with each bot's persona and flows, where it
  lists companies today.

## 5. Steps

Every step ends with `node scripts/verify.mjs` green, on branch `single-company`, started after `turn-loop-cleanup`
merges.

| Step | What | Crates | Net lines (estimate) |
|---|---|---|---|
| S1 | `serve` builds every configured engine at startup and runs one `Dispatcher` per engine under one `ShardSlots`; delete `registry/` (lazy build, eviction, quarantine, shard-fatal classification), `tenant_builder` and `UnknownTenant`. Still reads `tenants/` for now | app | about -1,700 |
| S2 | The hub's queues are made at startup, one per key, with no wake stream and no park on drop (`TenantChannel`'s `Drop`, `take_parked`, `next_active_tenant` go). **Fix the lost-reply blindness here (critique A#1):** `deliver` returns how many windows took the reply, and an undelivered reply is reported instead of `Ok(())`. `Dispatcher` takes its channel from the engine instead of being handed a second copy | channel-hub, channel-tcp, channel-http, engine, app | about -250 |
| S3 | Config: `[[bots]]` in `config.toml` replaces the `tenants/` overlays; one store, one datastore index, one key set. Delete `load_set`'s overlay merge, `PROCESS_OWNED`, `check_private_paths`, `check_index_prefixes`, the datastore overlay and `--tenant`, `shard_resolver` and `shard_datastore_keys`; `shard_platforms` maps numbers to bots | app, datastore | about -900 |
| S4 | Rename tenant to bot through identity (`Identity.bot`, the `bot` claim, one issuer) and the channels; session ids become `{bot}/{channel}/{subject}`; facts are scoped by `{channel}/{subject}`, so customer info is shared across bots; `ns-app token <bot>` | identity, channel-tcp, channel-http, app | about -100 |
| S5 | Admin UI: the company list becomes a bot list; company settings are shown once | app (Rust and JS) | about -300 (not measured) |

**Effect on other plans:**
- The cleanup plan's Phase 5 (`ns-registry`) is no longer needed.
- F21's unbounded channels in `registry/` go with S1.
- Flow switching keeps working per bot.

## 6. Tests removed with the code they test (each needs the owner's yes before its step)

- **S1:**
  - every test in `app/src/registry/mod.rs`. `a_companys_reply_reaches_the_window_with_its_elements` is rewritten
    against the new serve path rather than dropped.
  - `a_message_for_an_unknown_tenant_is_refused_not_built`.
- **S2:** `a_message_landing_during_tenant_teardown_is_not_lost` and the other park and wake tests. The hub's shutdown
  and sink tests stay.
- **S3:**
  - in `app/src/tenant.rs`, the overlay, process-owned-key, path-clash and index-prefix-clash tests. The flow, library
    and no-`tenants/` tests move to the bot list and stay.
  - in `app/src/factory.rs`, `the_shard_resolver_reads_every_tenants_keys` and
    `shared_auth_cannot_serve_more_than_one_tenant`.
- **S4:** `a_token_for_an_unknown_tenant_is_refused` becomes "a token naming an unknown bot is refused";
  `a_payload_signed_by_another_tenants_secret_is_refused` goes, since there is one company secret.
- **Kept, unlike the 6 Dec draft:**
  - the three `ShardSlots` tests;
  - `two_tenants_claiming_one_whatsapp_number_are_refused_naming_both`, which becomes "two bots on one number";
  - `factory_builds_two_tenants_with_different_personas_and_tools`, which becomes "two bots with different personas".
- **Not yet inventoried:**
  - the admin company-endpoint tests;
  - the channel-tcp and channel-http tests besides `whatsapp.rs`;
  - `app/tests/e2e.rs`;
  - testkit.

## 7. Questions for the owner

0. ~~Do the bots share anything at runtime?~~ Answered 6 Dec: yes, mainly customer info, so several bots in one
   process.
1. ~~What may differ per bot?~~ Answered 6 Dec, as proposed:
   - per bot: persona, flows, `rest_flow`, module or tool set, channel bindings;
   - shared: store, models, datastore, keys.
2. ~~Learned rules: one set or one per bot?~~ Answered 6 Dec: **one per bot**.
   - Each bot gets its own `learned_path` and ledger.
   - Its evolution pass mines only its own sessions, those whose id starts with `{bot}/`.
   - This lands in S3.
3. ~~Approve S1?~~ Approved 6 Dec, with its test removals.

## 8. Step state

| Step | State | Commit | Note |
|---|---|---|---|
| Research | done 6 Dec | | one read-only agent; it stopped at its turn limit, so section 6's "not yet inventoried" items stay open |
| Owner decisions | done 6 Dec | | bots are (b) and (c), separate programs such as sales and returns; old data need not survive; one process, customer info shared |
| Owner approval of S1 | done 6 Dec | | with the test removals in section 6 |
| S1 | done 6 Dec | see `git log` | `serve` builds every engine at startup; `registry/` (about 1,580 lines), `tenant_builder` and `UnknownTenant` deleted. Smoke run: `ns-app serve` built its engine and opened the store before any message, then listened. A reviewer agent found no must-fix; its three should-fix items are applied: any engine error, `max_requests` included, now stops `serve` (exit 3 for a cap, 1 for a failure; a capped engine left running would hold connections it never answers), `run_all` has a test, and the comments and `docs/connecting-clients.md` no longer describe the lazy build. The hub and channel crates still describe the wake stream; S2 removes it |
| S2a | done 6 Dec | 294de9c | `Hub::open` makes each company's queue at startup and returns its `TenantChannel`; `sender_for` no longer creates queues; `serve` opens every queue before the listeners bind. The wake stream, `next_active_tenant`, `tenant_channel`, `take_parked` and the park-on-drop are gone, with the assertions that only tested them (the last assertion of `the_last_ingress_out_shuts_the_hub_down`, the two wake assertions of the tcp test now named `a_companys_messages_reach_its_opened_queue_in_order`). `verify` green, 1678 tests. `a_message_landing_during_tenant_teardown_is_not_lost` was already gone with `registry/` in S1 |
| S2b | done 6 Dec | see `git log` | `deliver` returns how many windows took a reply; `TenantChannel::send`/`send_reply` return `ChannelError::Io` when none did. Under `Isolate` that ends the session task, and the next message starts a fresh one. With the owner's yes the same day, four tests that asserted `send` is `Ok` for a reply no window took now assert it fails (tcp `a_reply_to_a_departed_session_is_dropped_without_panic`, `a_client_cannot_choose_its_session_id`; http `a_turn_that_outlasts_the_wait_is_a_504_and_keeps_running`) or ignore the result of the timing flood (tcp `a_stalled_connection_does_not_delay_the_other_holder_of_its_session`). New test `a_reply_that_reaches_no_window_is_an_error`. `verify` green |
| S2c: `Dispatcher` takes its channel from the engine | deferred | | an engine API change plus 7 call sites; not needed for one company |
| S3 | built and merged into main 6 Dec | | detailed spec in `archive/2026-12-06-single-company-s3.md`: five commits, two `pub` fields on `ns-evolution`'s `PassConfig`, a `tenants/` folder stops startup, the overlay helpers stay for the admin until S5 |
| S3a | done 6 Dec | see `git log` | the datastore crate reads one `[datastore]` section: `TenantId`, `TENANT_DIR`, its `merge` and `ns-datastore --tenant` gone; the default `index_prefix` is `local`. The app lays a company overlay over the base with `tenant::datastore_of` until S5. Two approved S3b-2 test changes moved forward because S3a broke them: `with_datastore` sets `index_prefix = id`, and the second half of `two_companies_on_one_index_prefix_are_refused_naming_both` (each company on its id as default prefix) is deleted; the rest of that test goes with `check_index_prefixes` in S3b-2. `verify` green |
| S3b (S3b-1 and S3b-2 in one commit) | done 6 Dec | see `git log` | `[[bots]]` in config.toml (`load_bots`; per-bot `learned.<id>.toml` and ledger); a `tenants/` folder stops serve, the terminal, `token`, `evolve` and `eval-recall --live` (admin still starts). Deleted: `load_set`, `load_base`, `check_private_paths`, `check_index_prefixes` and their tests as approved. One commit rather than two because S3b-1 alone left the old loader dead outside tests, and the dead-code lint is not loosened. **Deviation:** `PROCESS_OWNED`, `holds` and `TenantError::ProcessOwned` stay for the admin's company pages until S5, because the admin test `a_company_whose_overlay_the_loader_refuses_says_so` needs them; the three `PROCESS_OWNED` tests are therefore kept too, on `load_one`. `factory_builds_two_tenants...` got its approved store edit here (forced by `load_set` going). `verify` green |
| S3c | done 6 Dec | see `git log` | `serve` opens one store and shares it across every bot's engine (`Mode::Serve { store }`); `serve_resolver(&[TenantConfig])` builds one key row per `web` bot from the one `[auth]` (`shard_resolver` gone); each bot's `whatsapp_numbers` route to it with the shared `[whatsapp]` secrets; `ns-app --bot <id>` picks the terminal's bot (first by default); `token` refuses a `web = false` bot. Beyond the spec: a `[whatsapp]` section that no number uses is refused (it was a parse error before), and a blank number is refused. Kept as is: `eval-recall --live` still refuses two or more bots, because an existing assertion says so. `verify` green |
| S3d | done 6 Dec | see `git log` | `ns-evolution`'s `PassConfig` gains `session_prefix` and `store_wide` (approved). With two or more bots each bot's pass mines, grades and replays only `{bot}/` sessions, and only the first bot runs the fact-fitness write (counted over every session), fact consolidation, digests and the embeddings backfill; the default config behaves as before. `ns-app evolve` goes through `load_bots` and takes `--bot <id>`. Known gap until S4 (a `shortcut:` comment): with two or more bots, terminal and shared-auth sessions are mined by no bot. `verify` green. **S3 is done; multi-bot `serve` is safe to run from here** |
| Cleanup after S3 (owner's ask) | done 6 Dec | see `git log` | no behaviour change: comments and docs that still described the registry, overlays at runtime, per-company keys and stores are corrected; `serve::one_tenant` folded into `pick_bot` plus a count check in `eval-recall --live`; `take_bot_flag` returns a typed `BotFlagError`; `evolve` usage names `--bot`; the S3 `shortcut:` list made accurate. Older test names that say "overlay" are left (renaming touches assertions); "tenant" in identifiers waits for S4. `verify` green |
| S3 merged | done 6 Dec | ce198fd | merged into main with the cleanup pass |
| S4 | built and merged into main 7 Dec | | detailed spec in `archive/2026-12-06-single-company-s4.md`: six commits (S4a rename, S4b-1 one key set, S4b-2 `iss` → `bot` claim, S4c session prefixes, S4d fact scope, S4e one WhatsApp account), crates identity, channel-hub, channel-tcp, channel-http, components-std and app |
| S4a | done 6 Dec | see `git log` | "tenant" becomes "bot" in identifiers, per the S4 spec table: `BotChannel` (hub module `bot.rs`), `Arrival.bot`, `Account.bot`, `Identity.bot`, `BotConfig`, `DEFAULT_BOT`, `BuiltBot`, `SharedAuthManyBots`, `LiveError::Bot`. None of the renamed structs is serialized; the `seen.rs` file format is unchanged. **Deviations:** the compiler forced identifier-only edits in tests outside the [S4a] list (recall_eval, tenant.rs, serve, identity `resolvers.rs`, the tcp and http `wire.rs`), and `admin/mod.rs:602` now reads `DEFAULT_BOT`; no assertion changed meaning. User-facing usage strings in `clients.rs` and `cli.rs` still say tenant. `verify` green |
| S4b-1 | done 6 Dec | see `git log` | one key set for the company: `SigningKeys` (was `TenantAuth`), `Hs256Verifier::new(keys, bots)` and `refusing_all()` (serve with no web bot reads no key); `verify` checks the signature before it looks the bot up, then refuses a bot not in the web list as `Denied::UnknownBot`. `iss` still names the bot. New tests: `the_bot_is_looked_up_only_after_the_signature` (fails when the order is reversed, checked), `refusing_all_refuses_a_well_signed_token`, `one_key_set_verifies_every_web_bots_token_and_refuses_a_closed_bots`. **Deviations:** fixture-only edits in tcp and http tests outside the [S4b-1] list (beta tokens signed with the one key, the new `verifier(key, bots)` signature); the renamed factory test's assert message says "must be refused" instead of "must find no key row"; the floor message says "revocation floor"; "key table" comments in `tenant.rs` and `config.example.toml` say "web list". `verify` green |
| S4b-2 | done 6 Dec | see `git log` | tokens name their bot in a `bot` claim: `Claims { bot, sub, iat, exp }`, `mint_hs256(key, bot, ..)` writes no `iss`, an extra `iss` is ignored, a token without `bot` (any token minted before S4) is refused as `Malformed`. New tests: `a_token_without_a_bot_claim_is_refused`, `a_bot_claim_holding_a_separator_is_refused`, `an_iss_claim_is_ignored`. Docs and examples say `bot`. **Deviations:** comment edits in `config.rs`, `serve.rs`, `factory.rs` beyond the spec's doc list; the `Malformed` message wording; no assertion beyond the two approved. `verify` green |
| S4c | done 7 Dec | see `git log` | every session id starts with its bot: shared-auth sessions are `{bot}/shared/{client id}` (`SharedTokenResolver`), the terminal's `{bot}/cli/{session}` (`cli::terminal_session`, used in `main.rs`; `--session`/`NS_SESSION` name only the last segment). `session_prefix` is `Some("{bot}/")` for every bot, one alone and the implicit `local` included; `filter_by_bot` and the S3d `shortcut:` are gone. `WithDesktop::spawn(.., session)` (decision 0.7): a desktop line typed before any terminal line lands on the terminal's session, not on `"cli"`. Approved assertion edits only: the [S4c] literals in tcp `wire.rs`, identity `resolvers.rs`, e2e and `every_bot_mines_only_its_own_sessions`. New tests: `terminal_session_starts_with_its_bot`, `a_desktop_line_before_any_terminal_line_lands_on_the_given_session`. Docs: `connecting-clients.md`, `config.example.toml`, the tcp crate docs. `verify` green |
| S4d | done 7 Dec | see `git log` | facts by customer: serve's `scope_for` is `fact_scope(sid)`, the session id after its bot segment (`sales/web/u1` → `web/u1`), a private fn in `factory.rs`; so one bot reads what another learned about the same customer on the same channel, and the channel keeps web and WhatsApp customers apart. Terminal and `eval-recall` stay `"global"`. Digests stay `"global"`, with a `shortcut:` at `config.rs` (serve has no cross-session digest recall). The spec's unverified point is checked: nothing in `crates/engine` or `crates/provenance` resolves a stored fact's `Provenance::UserInput` against the reading session's log (`fact_views` copies values; `classify` reads only the current log). New tests: `fact_scope_drops_the_bot_segment`, `a_fact_one_bot_writes_is_read_by_another_for_the_same_customer` (also checks another customer and other channels read nothing). The e2e scope closures mirror `fact_scope`; no assertion changed. Docs: `connecting-clients.md` (what bots share). `verify` green |
| S4e | done 7 Dec | see `git log` | the WhatsApp adapter holds the company's one `Account { access_token, app_secret, session_salt }` and a list of `whatsapp::Number { phone_number_id, bot }`; `WhatsApp::new(account, numbers, verify_token)`. One signature check replaces the `signed_by` loop and the per-number secret check; an empty app secret is refused as `NoSecret`. `factory::whatsapp_account` returns `Option<(Account, Vec<Number>)>`. Approved test changes: `a_payload_signed_by_another_tenants_secret_is_refused` deleted; `a_customer_id_never_appears_in_the_session_id` now `assert_eq!` (one customer is one subject on every bot's number); fixture-only edits in `shard()`, `two_tenants_on_one_endpoint_...`, the http `whatsapp()` and `each_whatsapp_number_reaches_its_bot`. New tests: `two_bots_numbers_give_one_customer_one_subject`, and beyond the spec `an_account_without_a_secret_refuses_every_delivery`. Docs: the `whatsapp.rs` module doc, `connecting-clients.md`. `verify` green. **S4 is built on `single-company`, not merged** |
| S4 review (owner's ask) | done 7 Dec | see `git log` | an independent reviewer read `main..single-company`: no must-fix. Applied: serve's scope choice moved into `factory::scope_mapping` with a test (`serve_scopes_facts_by_customer_and_the_terminal_by_global`), so reverting the wiring now fails a test; `connecting-clients.md` says forgetting is shared across bots too (a flow hand-off's `forget` or the model's `forget_fact` in one bot removes the fact for the others), which §4 of the spec did not say; two stale comments (`resolvers.rs` client-id segment, `factory.rs` shared bot). Left: spec §5 says the recall_eval tests are untouched, but S4a renamed `LiveError::Tenant` inside one (identifier only). `verify` green |
| S4 merged | done 7 Dec | see `git log` | merged into main with the review fixes |
| S5 | building on `s5-owner-answers` | | detailed spec `2026-12-07-single-company-s5.md`, approved by the owner 7 Dec: 19 commits S5a-S5s |
| S5a | done 7 Dec | see `git log` | nothing looks for `tenants/`: `refuse_legacy_tenants`, `TenantError::LegacyTenants` and both callers (`main.rs`, `eval-recall --live`) deleted; a leftover folder is ignored. `TENANT_DIR` stays for the admin until S5h. Approved deletions: `live_refuses_a_tenants_folder`, `a_tenants_folder_stops_startup_naming_it`; fixture only: `live_root` lost its overlay argument (11 call sites). Docs: `connecting-clients.md`, `README.md`, `config.example.toml`. `verify` green |
| S5b | done 7 Dec | see `git log` | a bot may name its model: `[[bots]] model` (`"model-id"` or `"provider:model-id"`) replaces `[llm.emitter] model` for that bot (`tenant::apply_bot_model`); a prefix naming another provider also clears the emitter's `base_url`, `api_key_env` and shape, and the same of a summarizer that follows it. The store's hosted encoder (`models::remote_encoder`) and the judge (`factory::judge_account`) read config.toml's `[llm]`. New tests: the seven of the spec in `tenant.rs` and `the_judge_runs_on_shared_llm_not_the_bot_s_model` in `factory.rs`. **Deviations:** the shared `[llm]` is `AppConfig.shared_llm` (serde skip, like `resolved_flow`), not a `BotConfig` field, because the store, encoder and judge take `&AppConfig`; `AppConfig::apply_llm_overrides` applies `NS_PROVIDER`/`NS_MODEL` to both (the four bot call sites use it). `BotSection.name` moves to S5l, its first reader, because an unread field fails the dead-code lint. The judge's key is now resolved on its own account: with a bot model, a missing config.toml key skips the judge only. Docs: `config.example.toml`, `connecting-clients.md`. `verify` green |
| S5c | done 7 Dec | see `git log` | a listed bot's named flow is looked for in `bots/<id>/flows/` first (`BOT_DIR`, `bot_flow_root`, `resolve_library(.., own)`), then in the shared `flows/`; one there that does not load or validate refuses the bot, the shared one does not stand in. The implicit bot and `load_overlay` pass no folder. A switched-off flow is never run, even when named (owner's answer c): the bot starts on no flow. Approved edit: `a_company_runs_the_one_flow_in_its_own_folder` is `a_bot_s_flow_is_found_in_its_own_folder` (assertion texts kept until S5q). New tests: the six of the spec. Docs: `flows-spec.md`. `verify` green |
| S5d | done 7 Dec | see `git log` | the Flows routes and the test chat take `?bot=<id>`: `flow_root` reads config.toml's `[[bots]]` (404 for an id no entry lists, `local` included with none; 400 for a bad id, a config that does not parse, and any `?company=`), the folder is `bots/<id>/`. The test chat's model is config.toml's with the bot's own `model`, its rest flow the bot's, else `[library] rest_flow`. A bot flow save that has a shared namesake says the bot's one stands in; the "now runs N flows" warning is gone. `/api/state` gains `bots: [{id}]`. Deleted: `company_config`, `company_flow_root`, `resolve_own_flows`, `TenantError::CompanyFlows`; `load_one` reads no flow folder. Approved: five tests deleted, five edited, the fixtures moved to `[[bots]]` (the `flows.rs` helper is `acme_bot`); five new tests. **Deviation:** the edited `a_bot_with_two_flows_in_its_folder_saves_and_still_loads` writes `[llm.emitter]` as a table, because a save cannot write into the inline `emitter = {..}` the old fixture had (an existing limit of `document::set`). Known gap until S5e: the page still sends `?company=` and gets 400. Docs: `flows-spec.md`. `verify` green |
| S5e | done 7 Dec | see `git log` | the shell's picker (`#shell-bot`) lists "Shared library" and config.toml's bots from `state.bots`, picks none by itself, and shows once there is a bot; `switchBot` reloads with `?bot=<id>` or without it. The editor (`flows.js`) reads `?bot=`, sends it, and says bot in every label, the map mode (`bot map`) and its identifiers; the "N flows does not start" warning and the `tenants/` hints are gone. The rest-flow picker reads the bot's rest flow from `/api/try/setup` and saves `{bot, values: {rest_flow}}`, which the server refuses until S5l (known gap). Approved edit: `the_shell_carries_the_flows_tab_and_the_bot_picker`; new: `the_shell_and_the_editor_ask_for_a_bot`. **Deviation:** `settings.js` keeps a local `switchCompany` reload for its company pages until S5i deletes them, since the shell no longer has one. Manual check in a browser not run (no browser here); the API paths it uses are tested. `verify` green |
| S5f | done 7 Dec | see `git log` | one test chat, several bots (owner's answer 9): a test chat's session is `{bot}/try/{chat}` (`local/try/{chat}` in the shared library's editor), its fact scope serve's own `factory::fact_scope` (now `pub(crate)`), so every bot of one chat reads `try/{chat}`; each bot keeps its own log and flow state. The editor keeps its chat id in `sessionStorage` (`ns_try_chat`), so a bot switch keeps the made-up customer; "new chat" makes a new one. New tests: the four of the spec. `verify` green |
| S5g | done 7 Dec | see `git log` | `library::list(root, base)` names the bots that use an entry by the loader's rule (a bot's own `persona`/`modules`, else config.toml's `[library]`, listed as "the process"). The group routes, `GroupRequest`, `/api/state.groups` and `Survey.configs` are gone. `document::write` and `secrets::write` replace the file in one rename and never remove it first (checked on this PC: std's rename replaces an existing file on Windows. **Corrected in S5n:** the S5g tests had a reader beside 200 saves assert it never saw the file missing; that failed once on Windows, where a replacing rename is not atomic for a reader opening the file at that moment. The tests now check what the code guarantees: a save replaces the file, leaves no temporary, and one that fails before the rename leaves the old file as it was). `Admin.saving`, a `std::sync::Mutex<()>` taken with `PoisonError::into_inner`, is held by every save from its read to its write (the new test fails 5 of 5 without it). Approved deletions: the two group tests. Fixture only: `an_entry_names_every_bot_that_uses_it` (bots acme, beta and gamma, gamma on another persona so the lists stay), `a_shared_persona_reports_every_company_it_reaches`, three `library.rs` call sites losing the third argument, the eight `Admin {..}` literals gaining the lock. New: the three of the spec. **Deviation:** `AppConfig.groups` is kept, unread outside one test, with `#[cfg_attr(not(test), expect(dead_code))]` and the owner's answer 6 as the reason. `verify` green |
| S5h | done 7 Dec | see `git log` | the admin reads and writes `config.toml` only: `save_settings` takes both owners' fields into it, `would_start(doc)` judges every bot, `survey` reads config.toml alone (no bot models until S5j), `SaveRequest` refuses unknown keys. Deleted from `admin/mod.rs`: `add_company` and `/api/company`, `company_path`, `company_ids`, `shared_with_many`, `env_suffix`, `CompanySummary`, `emitter_model`, `reachable_by`, `missing_values`, the overlay half of the survey; `/api/state` sends `companies: []`, `summaries: []`, `company: {values: {}}` until S5j. Deleted from `tenant.rs`: `PROCESS_OWNED`, `load_one`, `load_overlay`, `names_a_library_persona`, `overlay`, `holds`, `merge`, `TENANT_DIR`, `TenantError::{Missing, Malformed, ProcessOwned}`; `datastore_of(base, id)` reads config.toml's section alone. Approved: 22 tests deleted, 4 edited (`a_bot_tab_field_saves_to_config_toml`, `the_datastore_keys_are_labelled_as_used`, `router_pointer_and_recall_save_to_config_toml`, the `..` reference test on config.toml), 1 fixture (`admin_saves_config_with_bots`), 1 new (`a_save_naming_an_unknown_key_is_refused_and_writes_nothing`); the test helpers `tenants()` and `two_companies_on_one_key` went with their last users. Known gap for one commit: `settings.js` still sends `company` with each save, refused now, and offers "Add company" (404); S5i removes both. Net about -1,300. `verify` green |
| S5i | done 7 Dec | see `git log` | the settings page forgets companies: no `company` from the address, no file targeting (`target`, the "inherit" persona mode, the per-company flag fallback), no Companies section, `sharedWithMany`, `sharingNote`, `unusedUnderShared` or minted company suffixes; a save sends `{values}` alone and every section says `config.toml`; `sectionsOn` draws `always` and `nocompany` sections. Every label that said company says bot or config.toml. New test: `the_settings_script_reads_no_company`. Closes the S5h gap. Manual check in a browser not run (no browser here). `verify` green |
| S5j | done 7 Dec | see `git log` | keys without companies: `variables_named(base)` reads config.toml alone, names its signing keys ("the current signing key", "the previous signing key", path `auth.signing_key_envs`) and, for each bot whose own `model` reaches another provider key than config.toml's, that key under `bots.<id>.model`. Deleted: `Reference.company`, `SecretStatus.{companies, process, shared}`, `owners_referencing` and its check, `company_provider_keys`, `picks_a_provider`, `chosen_preset`, the three `/api/state` placeholders; the `.env` header names config.toml only. **Spec gap filled:** `remove_secret` refuses a key `[auth] signing_key_envs` names while `serve.auth = "jwt"` (serve does not start without it), the rule the new test asks for; any other key is removed as before. `variables_named` takes no bot-model list: it reads `base.bots` itself. Approved: 5 tests deleted, 7 edited, fixtures; 2 new (`a_bot_without_a_model_names_no_key_of_its_own`, `under_jwt_the_signing_keys_are_in_the_keys_tab`). `verify` green |
| S5k | done 7 Dec | see `git log` | the schema knows bots: `Owner { Config, Bot }` (config.toml's tables, or keys of one `[[bots]]` entry), `Shown { Always, Bots, NoBots }`; `field()` and `choice()` lose the owner argument (`Config`), `bot_field()` makes the eight bot keys. Sections: new on the Bot tab while bots are listed, the bot's model, persona, modules, flows and reach; the Persona, Modules, Shared flow and Rest flow sections only while none are; the Model section always ("config.toml's model; a bot may name its own"); new under Advanced while bots are listed, "What a bot takes when it leaves a field out"; Database always (one store). Deleted: the company Model section, "The model every company inherits", "The persona every company inherits", "This company". `save_settings` takes `Config` fields only, so a bot key cannot land at the top of config.toml before S5l's bot saves. `settings.js` draws `nobots` sections. Approved: 2 tests deleted, 2 edited, 2 fixtures; new `every_bot_field_is_a_key_a_bots_entry_accepts`. `verify` green |
| S5l | done 7 Dec | see `git log` | bots are added and their fields saved: `document::{set_bot, add_bot, bot_ids}` edit one `[[bots]]` entry (an inline `bots = [..]` is refused with a message, an unknown id is refused); `POST /api/settings {bot, values}` takes `Owner::Bot` keys into that entry, with `modules` in three states (`null` removes, an array, empty included, is written); flow and rest-flow names pass the library-name check, so `..` is refused there as for personas and modules; `POST /api/bot {id}` appends an entry, refuses a bad or taken id (ignoring case), moves `[whatsapp] phone_number_id` into the first bot's `whatsapp_numbers` in the same write, and for the first bot returns what `local` leaves behind (its learned file, ledger and conversations). Owner's answer b: `BotSection.name` and a "This bot's name" section; a name over 64 characters or with a control character is refused at the save; `/api/state.bots` carries it. Closes the S5e gap: the flow editor's rest-flow picker saves. New tests: the 5 `document.rs` and 9 `mod.rs` ones of the spec, plus `renaming_a_bot_changes_only_its_name` and `a_name_too_long_or_with_a_control_character_is_refused`; fixture: `/api/bot` in the token-route list. Checked: a pushed `[[bots]]` after another table parses, and one bot edit leaves the rest of the file byte for byte. **Deviation:** `name` arrives here rather than in S5b (first reader). `verify` green |
| S5m | done 7 Dec | see `git log` | bots are removed and the id cannot change: `document::remove_bot` takes one entry out (and the `bots` key with the last one), keeping every comment; `POST /api/bot/remove {id}` removes it, passes `would_start`, writes, and lists what stays on disk (the learned file and ledger when there, `bots/<id>/`, its conversations in the store). Removing the last bot makes the process `local` again and moves its one WhatsApp number back to `[whatsapp] phone_number_id` (more than one is refused, naming why). `POST /api/bot/rename` replaces `/api/company/rename` and says the id cannot change and Rename changes the name. No file is moved. Both routes are in the token-route list. Approved edit: `a_bot_s_id_cannot_be_changed_and_the_refusal_says_why` (owner's answer b: same meaning, "store file" becomes "learned", the reply names `name`). New tests: the 5 of the spec. `verify` green |
| S5n | done 7 Dec | see `git log` | bots are read: `/api/state.bots[]` rows carry `id`, `name` when set, `values` (all nine bot keys as written, null for one left out, via the new `document::bot_get`), `model` (what the bot's emitter resolves to), `reach` (web and socket tokens, each WhatsApp number) and `problem` (the loader's refusal on the row of the bot it names, or on every row when it names none; a role that does not resolve). `/api/state.botsWarning` says when two or more web bots run under `shared` (serve refuses that set). `process.values` now holds config.toml's own fields only (it had picked up the bot keys read as top-level paths). New tests: the 6 of the spec. **Edits to tests added in S5:** `the_state_lists_bots_as_objects_with_an_id` (S5d) and `renaming_a_bot_changes_only_its_name` (S5l) compare ids and names rather than whole rows, which now carry more; the two S5g write tests are made deterministic (see the S5g row). `flows_without_default` arrives with S5o. `verify` green |
| S5o | done 7 Dec | see `git log` | the default flow (owner's answer c): `GET /api/flows` carries `default` (the bot's `flow`, else `[library] flow`) and `warning` ("N flows and no default: ns-app runs none of them", or "its default X is switched off: ns-app runs no flow"), each only when there is one, so the list keeps its old shape otherwise. The first flow saved into an empty bot folder, while the bot has no default and the flow is not switched off, becomes its default in the same request (`Admin::make_default`: under the save lock, through `would_start`); the reply says so, or says why not while keeping the saved flow. Bot rows carry `flows_without_default` and `flow_warning`. The editor marks the default and offers "make default" (a save of the bot's `flow`), and shows the warning. Never a refusal: the folder does not stop startup. New tests: the 5 `flows.rs` and 2 `mod.rs` ones of the spec. Manual check in a browser not run. `verify` green |
