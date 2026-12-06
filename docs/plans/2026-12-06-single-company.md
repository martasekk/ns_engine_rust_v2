# One company per instance

**Date:** 2026-12-06. **State:** researched and drafted 6 Dec; **waiting for the owner** (section 5). Nothing built.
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

## 2. Shape after the change

- `main` loads one config: `config.toml` plus a flows folder beside it.
- `serve`:
  1. checks the trace, the address and the one resolver (the existing `serve_resolver`, `factory.rs:183`);
  2. creates the hub and binds TCP and HTTP on it;
  3. builds the engine eagerly with `Mode::Serve`;
  4. runs one `Dispatcher`, the same way the terminal does.
- **The hub** keeps session routing for replies (`outbound.rs`) and the shutdown counting. It gets one inbound queue,
  with no wake and no park.
- **The one key: `company_id`.** A config key `company_id`, default `local`, keeps today's values for:
  - the session prefix;
  - the `iss` check;
  - the default `index_prefix`;
  - the trace name.

  So stored conversations, facts, tokens and indexes keep matching.

## 3. Steps

| Step | What | Crates | Net lines (estimate) | On-disk change |
|---|---|---|---|---|
| S1 | `serve` builds one engine eagerly and runs one `Dispatcher` on a hub channel when there is one company; the registry path stays for more than one | app | +60 | none |
| S2 | `serve` refuses more than one company; delete `registry/`, `tenant_builder`, the `shard_*` checks, `SharedAuthManyTenants`, `UnknownTenant`, `[engine] shard_worker_slots` | app | about -1,900 | none (the config key goes; `config.example.toml` updated) |
| S3 | delete `ShardSlots` and `with_shard_slots` | engine | about -120 | none |
| S4 | the hub gets one inbound queue: delete `queues.rs`, `tenant.rs`, the wake stream; `sender_for(tenant)` becomes one sender. **Fix the lost-reply blindness here (critique 6 Dec, A#1):** `deliver` returns how many windows took the reply, and the new channel reports an undelivered reply instead of `Ok(())`. `Dispatcher` takes its channel from the engine instead of a second copy | channel-hub, channel-tcp, channel-http, engine, app | about -350 | none |
| S5 | config without overlays: add `company_id`; flows move from `tenants/<id>/flows/` to a folder beside `config.toml`; delete `load_set`, the overlay merge, `PROCESS_OWNED`, `check_private_paths`, `check_index_prefixes`, the datastore overlay and `--tenant` | app, datastore | about -1,000 | **yes:** a `tenants/<id>.toml` moves into `config.toml` by hand; the plan names each key |
| S6 | identity: one key set, `iss` checked against `company_id` | identity, app | about -100 | none if `company_id` keeps the old id |
| S7 | admin UI: no company list, no add company, no `?company=`; Settings and Flows become top-level tabs | app (Rust and JS) | about -500 to -800 | none |

S1 to S4 change only runtime wiring. S5 to S7 change config and the UI and wait for the answers in section 5.

**Effect on other plans:**
- The cleanup plan's Phase 5 (`ns-registry`) is no longer needed.
- F21's unbounded channels in `registry/` go with S2.
- The single-company branch should start after `turn-loop-cleanup` is merged, because both edit `app/src/factory.rs`.

## 4. Tests removed with the code they test (each needs the owner's yes)

- **S2:**
  - every test in `app/src/registry/mod.rs`. One of them, `a_companys_reply_reaches_the_window_with_its_elements`, is
    rewritten against the new serve path, because its point (reply elements reach the window) still holds.
  - in `app/src/serve.rs`: `a_message_for_an_unknown_tenant_is_refused_not_built`,
    `a_tenants_trace_is_named_for_the_tenant_not_the_default`.
  - in `app/src/factory.rs`: `two_tenants_claiming_one_whatsapp_number_are_refused_naming_both`,
    `the_shard_resolver_reads_every_tenants_keys`, `shared_auth_cannot_serve_more_than_one_tenant`,
    `factory_builds_two_tenants_with_different_personas_and_tools`.
- **S3:**
  - `one_turn_at_a_time_across_two_dispatchers`;
  - `two_dispatchers_sharing_one_shard_cap_never_exceed_it`;
  - `a_shard_cap_of_zero_is_floored_at_one`.
- **S5:** in `app/src/tenant.rs`, the overlay, process-owned-key, path-clash and index-prefix-clash tests (13 named in
  the research notes). The flow, library and no-`tenants/` tests move with the code and stay.
- **S6:**
  - `a_token_for_an_unknown_tenant_is_refused` becomes "a token with the wrong `iss` is refused";
  - in `whatsapp.rs`: `two_tenants_on_one_endpoint_are_separated_by_phone_number_id`,
    `a_payload_signed_by_another_tenants_secret_is_refused`.
- **Not yet inventoried:** the admin company-endpoint tests (FS-1 added 4, plus 1 in `try_chat`), the channel-tcp and
  channel-http tests besides `whatsapp.rs`, `app/tests/e2e.rs`, testkit.

## 5. Questions for the owner

1. **What are "multiple bots"?** The answer decides S5 to S7:
   - (a) flows inside one bot, which is today's model;
   - (b) one bot per channel or WhatsApp number, e.g. a web bot and a WhatsApp bot with different personas;
   - (c) several personas or configs that share one company and one store;
   - (d) one bot per process, so several processes.

   (a) and (d) need no bot concept in the code. (b) and (c) keep a small list of bots in the config in place of today's
   tenant overlays.
2. **Approve S1 to S3** (runtime only, no on-disk change), including the tests in section 4 for S2 and S3?
3. **Keep `company_id`, default `local`?** It stays the session prefix, the `iss` check and the default
   `index_prefix`, so existing conversations, facts, tokens and indexes keep working. Recommended: yes.

## 6. Step state

| Step | State | Commit | Note |
|---|---|---|---|
| Research | done 6 Dec | | one read-only agent; it stopped at its turn limit, so section 4's "not yet inventoried" items stay open |
| Owner approval | waiting | | section 5 |
| S1-S7 | not started | | |
