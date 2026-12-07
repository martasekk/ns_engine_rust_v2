# S4 spec: tenant becomes bot; every session id starts with its bot; customer facts shared across bots

**Archived 7 Dec:** built and merged into main; step state is in `../2026-12-06-single-company.md` §8.

State: **approved by the owner 6 Dec as written (S4e included); built 7 Dec and merged into main the same day.** Drafted 6 Dec. Base `main` ce198fd (S1-S3 and the cleanup pass merged). Line
numbers are on that HEAD. This was read-only research: nothing was compiled or run. Packages: `ns-identity`,
`ns-channel-hub`, `ns-channel-tcp`, `ns-channel-http` and `ns-app`, plus `ns-components-std` if decision 0.7 is yes.

## 0. Owner decisions this spec asks for
1. **Token claims: `bot`, `sub`, `iat` and `exp`. `iss` is neither read nor minted** (section 2). Config has no
   company id to check an issuer against, and one key set per process already proves who issued the token.
   - Alternative (B): a new config key `[auth] issuer`, with a required `iss` equal to it and a new
     `Denied::WrongIssuer`. It costs about 30 lines and a config-schema change, and buys nothing while one process
     holds one key set.
   - Rejected: carrying the bot in `aud`. RFC 7519 allows `aud` to be an array, and "which bot" is not "which
     audience".
2. **Public items in the library crates:**
   - **Added:** `Hs256Verifier::refusing_all()` (S4b-1); `whatsapp::Number { phone_number_id, bot }` (S4e).
   - **Removed:**
     - the `HashMap<String, TenantAuth>` argument of `Hs256Verifier::{new, with_clock}`. The new argument is
       `(SigningKeys, BTreeSet<String>)`;
     - `Claims.iss`, replaced by `Claims.bot` (S4b-2);
     - `Account.phone_number_id` and `Account.bot`, which move to `Number`; `WhatsApp::new` takes
       `(Account, Vec<Number>, String)` (S4e).
   - **Changed signatures:**
     - `mint_hs256`'s second parameter now names the bot claim (S4b-2);
     - `WithDesktop::spawn` gains `session: SessionId` (S4c, if 0.7 is yes).
   - **Renamed:**
     - `TenantAuth` → `SigningKeys`;
     - `Denied::UnknownTenant { tenant }` → `UnknownBot { bot }`, and the `tenant` fields of `BadSignature` and
       `WrongSharedToken` → `bot`;
     - `CannotMint::BadClaim { what: "tenant" }` → `"bot"`;
     - everything in the section 3 table.
3. **Shared-auth sessions become `{bot}/shared/{client id}`** (they are the client's raw id today). That edits
   literal values in 11 channel-tcp tests, 1 e2e test and 1 identity test. Each still means what it meant
   (section 5).
4. **Terminal sessions become `{bot}/cli/{session}`.**
   - `--session`/`NS_SESSION` now name only the last segment. The default stays `cli`, giving for example
     `local/cli/cli`.
   - `ns-app dump/echo <session_id>` still take the full id.
5. **The S3d session filter applies to every bot, including one bot alone.** `one_bot_has_no_session_prefix`
   becomes `every_bot_mines_only_its_own_sessions`. Sessions already in a test store that do not start with their
   bot (`cli`, the shared-auth client ids) stop being mined; the owner said old data may go. No other app test runs
   a pass over a `load_bots` config (checked, section 7).
6. **S4e: the WhatsApp adapter holds one account (secret, salt, token) and a list of numbers, each mapped to a
   bot.** This makes "one customer is one subject on every bot's number" structural. It also lets
   `a_payload_signed_by_another_tenants_secret_is_refused` go, as plan §6 says. If the answer is no, S4e is
   dropped, that test stays (renamed), and S4d adds the same-subject test over two accounts that share a salt.
7. **Fix in S4c: the desktop compose box's first line lands on session `"cli"`** (`components-std/src/
   desktop_channel.rs:124`), not on the terminal's session.
   - The fix changes `WithDesktop::spawn` (`:89`) to take the session. That is one signature in a fifth crate,
     with one call site (`factory.rs:522`).
   - Without the fix, a desktop line typed before any terminal line goes to a session that no bot mines and that
     the terminal does not hold. The bug exists today with `--session`; S4 makes it the default.
8. **Left as they are:**
   - Digests stay under `"global"` (section 4).
   - `eval-recall --live` still refuses two or more bots. Nothing in S4 needs that changed, and changing it needs
     the owner's yes for `live_tenant_applies_the_tenant_overlay`'s assertion.
   - The engine's `dispatch.rs` comments are not touched; that crate is not in S4.
9. **The test deletions and assertion edits** in section 5. **Six commits** (section 6), because the token change
   split in two keeps each run's pre-read under about 450 lines.

## 1. Where the plan is wrong against the code
- **"Session ids become `{bot}/{channel}/{subject}`"** is already true for JWT and WhatsApp. S3c made `iss` the bot
  id, and `Account.tenant` holds the bot id (`factory.rs:352-358`). Only shared-auth ids (`resolvers.rs:59-68`,
  verbatim) and the terminal's (`cli.rs:132`, `"cli"`) lack the bot. Every JWT session assertion in the tests
  stays as it is.
- **Crates.** `channel-hub` must be in scope: `TenantChannel` is its public type (`lib.rs:57`, `tenant.rs:16`).
  `components-std` is needed for decision 0.7.
- **"About -100".** The rename nets 0. Dropping the key table saves about 20 lines and S4e about 30; the new tests
  add about 120. Expect about **+60 net**.
- **"`iss` becomes the company's one issuer".** No company id exists anywhere in config. See decision 0.1.
- **§6, "`a_payload_signed_by_another_tenants_secret_is_refused` goes, since there is one company secret".** This
  holds only if the adapter stops holding a secret per number (S4e). Today `Account` still has one
  (`whatsapp.rs:50-63`), and `accept` checks that the secret matching the signature belongs to the named number
  (`:113-145`). The test covers live code until that goes.
- **§6 misses `a_token_for_one_tenant_cannot_reach_another`** (`channel-tcp/tests/wire.rs:710`). Its first half
  signs with "the other company's key", and that key no longer exists.
- **§4, "the sales bot sees what the returns bot learned"** holds for facts but not for digests. Every mode writes
  digests under `"global"` (`config.rs:1839`, `pass.rs:1058-1063`), and serve reads them under the turn's scope
  (`turn/run.rs:43, 277`, `retrieval.rs:70, 129`). So serve has no cross-session digest recall today, and none
  after S4. Nothing leaks.

## 2. Token, claims and resolvers (`ns-identity`)
- **`Claims`** (`vocabulary.rs:29-37`) becomes `{ bot, sub, iat, exp }` (S4b-2).
  - The serde derive has no `deny_unknown_fields`, so a token that also carries `iss` still parses, and `iss` is
    ignored.
  - A token without `bot` (any token minted before S4) fails the payload parse as `Malformed`. Its message becomes
    "a JSON object with bot, sub, iat and exp".
- **One key set (S4b-1).**
  - `TenantAuth` (`jwt.rs:25-42`) is renamed `SigningKeys`; its fields are unchanged.
  - `Hs256Verifier { tenants: HashMap<String, TenantAuth> }` becomes
    `{ keys: Option<SigningKeys>, bots: BTreeSet<String>, clock }`.
  - Constructors: `new(keys, bots)`, `with_clock(keys, bots, clock)` and `refusing_all()`. The last is for serve
    with no web bot: no key is read, as today's empty table at `factory.rs:189`. It refuses every token as
    `UnknownBot` once the payload parses.
  - The bot list cannot go: a `web = false` bot still has a hub queue for WhatsApp, so a list of web bots is what
    keeps a signed token from reaching it.
- **Order in `verify`** (`jwt.rs:71-163`):
  1. header and algorithm;
  2. claims parse;
  3. the signature over both keys, constant time as today. This moves *before* any bot lookup: the lookup came
     first only because the key depended on `iss` (`:102-107`);
  4. `valid_claim` on the bot claim and `sub`. A `/` in the bot claim would escape the first segment;
  5. the bot in `bots`, else `Denied::UnknownBot { bot }`;
  6. expiry, the future-`iat` check, lifetime and floor, unchanged.

  In S4b-1 the bot claim is still `iss`; S4b-2 only moves it to `bot`.
- **`Denied`** (`vocabulary.rs:46-67`):
  - `UnknownTenant { tenant }` becomes `UnknownBot { bot }`;
  - `BadSignature { tenant }` becomes `BadSignature { bot }` (the claimed bot, for the log line);
  - `WrongSharedToken { tenant }` becomes `{ bot }`;
  - the messages lose "tenant".
- **`mint_hs256(key, bot, subject, issued_at, lifetime)`** (`issue.rs:42-80`) writes `{"bot","sub","iat","exp"}`
  with no `iss` (S4b-2).
- **`ns-app token <bot>`** (`cli.rs:486-550`) keeps its shape and mints for the bot, from the current key. Its
  refusals say "bot" (no test asserts the word, checked).
- **`session_id(bot, sub)`** still returns `{bot}/web/{sub}` (`vocabulary.rs:111-114`). Only the parameter name
  changes.
- **`SharedTokenResolver`** (`resolvers.rs:33-80`) still serves exactly one web bot (`SharedAuthManyBots`
  otherwise). Its identity's session becomes `{bot}/shared/{client id}` (S4c).
  - There is no charset check. The server chooses the bot segment, and the `shared` channel segment keeps an
    anonymous session's fact scope (`shared/...`) apart from every verified `web/...` and `whatsapp/...` scope,
    even when one store is later served under JWT.
  - A `valid_claim` check would also break the 8 KB hello padding in `an_oversized_hello_is_refused_...`.
- **TCP, WebSocket and POST** take `(bot, session)` from the identity (`listener.rs:291-292, 350`;
  `chat.rs:104-105, 188`; `messages.rs:49-60`) and are otherwise unchanged. `SHARED_TENANT` becomes `SHARED_BOT`
  (`listener.rs:17`).
- **WhatsApp** keeps `{bot}/whatsapp/{hmac(salt, wa_id)[..32]}` (`whatsapp.rs:212-225`).
  - With one shared salt (S3c), the same customer gets the same subject on every bot's number. That is what makes
    the fact scope `whatsapp/{subject}` shared.
  - S4e makes the salt one value structurally, as `WhatsApp::new(Account { access_token, app_secret,
    session_salt }, numbers: Vec<Number>, verify_token)`. The `signed_by` loop (`:113-125`) and the per-number
    secret check (`:140-145`) become one signature check.

## 3. Rename: what changes now, and what waits for S5
**S4a, identifiers only.**

| Crate | Item | Change |
|---|---|---|
| channel-hub | `TenantChannel`, mod `tenant` (`tenant.rs` → `bot.rs`) | renamed to `BotChannel`, mod `bot` |
| channel-hub | `Hub::open(tenant)`, `sender_for(tenant)` (`queues.rs:38, 60`) | parameter becomes `bot` |
| channel-tcp | re-export of `TenantChannel` (`lib.rs:78`); `SHARED_TENANT` (private) | renamed to `BotChannel`, `SHARED_BOT` |
| channel-http | `Arrival.tenant` (`platform.rs:33`); `Account.tenant` (`whatsapp.rs:54`) | renamed to `bot` |
| channel-http | `SeenIds::first_time(tenant, ..)` (`seen.rs:87`); the `UnknownAccount` message | parameter becomes `bot`; "no bot claims". The file format is unchanged |
| identity | `Identity.tenant` (`vocabulary.rs:14`); `WrongSharedToken { tenant }` | renamed to `bot` |
| app | `TenantConfig` (`tenant.rs:97`), `DEFAULT_TENANT` (`main.rs:24`), `BuiltTenant` (`factory.rs:400`) | renamed to `BotConfig`, `DEFAULT_BOT`, `BuiltBot` |
| app | `StartupError::SharedAuthManyTenants { tenants }`, `MissingSigningKeys { tenant }` (`factory.rs:84-100`) | renamed to `SharedAuthManyBots { bots }`, `MissingSigningKeys { bots }` |
| app | `LIVE_TENANT`, `live_tenant`, `LiveError::Tenant` (`recall_eval.rs:2201, 2702, 2388`) | renamed to `LIVE_BOT`, `live_bot`, `LiveError::Bot` |
| app | `trace_tenant`, `tenant_channel_of`, locals named `tenant` in `serve.rs`, `main.rs`, `cli.rs`, `factory.rs`; `clients.rs` parameters | renamed to `bot`-named equivalents |
| tests | `tenant_recv` helpers (tcp `:188`, http `:132`) | renamed to `bot_recv` |

**Changed in a later commit** (they change anyway, so they are not touched twice):
- in S4b-1: `TenantAuth`, `Hs256Verifier::{new, with_clock}`, `Denied::UnknownTenant`, `BadSignature`, and
  `factory::tenant_auth`, which becomes `signing_keys`;
- in S4b-2: `Claims` and `mint_hs256`;
- in S4e: `whatsapp::Account` and `WhatsApp::new`.

**Left for S5,** which deletes the overlay half of `tenant.rs` first:
- the module name `tenant.rs` and `TenantError` with its `tenant` fields (50 uses, most on overlay variants);
- `TENANT_DIR`, `refuse_legacy_tenants` and `LegacyTenants`, which name the legacy folder;
- every `admin/` identifier and the admin's company pages;
- test names that say tenant or company, unless S4 edits that test's body. `clients.rs`'s throttle tests stay as
  they are.

**Size.** S4a is about 300 changed lines, net 0, done by pattern plus `cargo check`. The behaviour commits change
about 450 lines, about +60 net.

## 4. Fact scope: `{channel}/{subject}` (S4d)
- **Written and read through `EngineConfig.scope_for`** only (`turn/run.rs:43`, `turn/memory.rs:128`), set at
  `factory.rs:594-598`.
  - Serve's closure `|sid| sid.0.clone()` becomes `|sid| fact_scope(sid).to_string()`, with a private
    `fn fact_scope(&SessionId) -> &str`. It returns the id after its first `/`, or the whole id when there is none.
  - It is app-private: no public item. The alternative, `nsidentity::customer_of` beside `session_id`, would be a
    new public function.
- **Unchanged:**
  - the terminal and `eval-recall` (`"global"`, `factory.rs:597`, `recall_eval.rs:2197`);
  - pinned prefixes (`user.`), which are fact-key prefixes (`turn/memory.rs:85`), not scopes;
  - `consolidate_facts` and the fitness write, which walk `store.scopes()` and each manifest's own scope
    (`fitness.rs:185-200`);
  - the admin test chat, which uses its own in-memory store (`try_chat.rs:168, 308`; S5).
- **Digests stay `"global"`** (decision 0.8). The comment at `config.rs:1836-1839` gets a `shortcut:`: serve has no
  cross-session digest recall; upgrade by passing a scope mapping to `write_session_digests` (`ns-evolution`).
- **Events stay per session**, because the session id keeps the bot. The active flow is folded from events, so it
  stays per bot. Flow inputs read facts, so the returns flow may find an order number the sales bot learned. That
  is intended.
- **Reading another session's facts already happens:** the terminal shares `"global"` across `--session` ids.
  Unverified: whether anything resolves a fact's `Provenance::UserInput { turn }` against the reading session's
  log. The S4d run greps `crates/engine` and `crates/provenance` for that before its first edit.
- **Concurrency.** Two bots' engines can write one scope at once (one customer, two sessions). SQLite serializes
  the writes, and on the same key the later write supersedes the earlier, as two turns of one session do today.

## 5. Tests (each deletion or assertion edit needs the owner's yes). Tags are the commit that makes the change.
**Deleted:**
- [S4e] `whatsapp.rs:375` `a_payload_signed_by_another_tenants_secret_is_refused`. The per-number secret is gone.

**Assertion edits, meaning kept:**
- [S4b-1] `jwt.rs:381` `a_token_for_an_unknown_tenant_is_refused` → `a_token_naming_an_unknown_bot_is_refused`
  (`UnknownTenant` → `UnknownBot`).
- [S4b-1] `factory.rs:1310` `a_web_disabled_bot_has_no_key_row_so_its_token_is_refused` →
  `a_token_naming_a_web_disabled_bot_is_refused` (`UnknownTenant` → `UnknownBot`).
- [S4b-1] tcp `a_token_for_one_tenant_cannot_reach_another` (`:710`) → `a_token_reaches_only_the_bot_it_names`.
  - The forged half signs with a key that is not the company's and names `acme`. It is still closed, with nothing
    received.
  - The distinct-sessions half (`acme/web/u1` vs `other/web/u1`) is unchanged.
- [S4b-2] `issue.rs:123` `claims.iss` → `claims.bot`; `issue.rs:154` `what: "tenant"` → `what: "bot"`.
- [S4c] Shared-auth session values `X` → `local/shared/X`, in `sid(..)` and in the reply lines:
  - tcp `wire.rs`, 11 tests and about 33 literals: `two_sessions_each_receive_only_their_own_replies`,
    `the_connection_past_the_cap_...`, `a_reply_to_a_departed_session_...`, `two_connections_on_one_session_...`,
    `closing_one_of_two_connections_...`, `a_stalled_connection_does_not_delay_...`,
    `a_malformed_line_is_ignored_...`, `a_silent_connection_is_dropped_...`, `an_oversized_hello_...`
    (`sid(&session)`), `a_reply_with_elements_reaches_two_connections_...` (the `choices_line`/`form_line`
    argument) and `a_malformed_answer_line_is_ignored_...`;
  - identity `the_shared_token_resolver_is_loopback_only_...` (`resolvers.rs:142`);
  - e2e `serve_answers_a_tcp_client_through_the_dispatcher` (`e2e.rs:217, 227`, `"s1"`).
- [S4c] `tenant.rs:2024` `one_bot_has_no_session_prefix` → `every_bot_mines_only_its_own_sessions`: `None` becomes
  `Some("local/")` and `Some("sales/")`; the two-bot half is unchanged.
- [S4e] `whatsapp.rs:412` `a_customer_id_never_appears_in_the_session_id`: `assert_ne!(a, b, "one salt per
  company")` → `assert_eq!`, "one customer is one subject on every bot's number". **It changes meaning on
  purpose:** that is S4's goal.

**Fixture or identifier only, assertions unchanged:**
- [S4a] `.tenant` → `.bot` in: factory `:1340, 1381`, whatsapp `:396, 401`, http `:595`, e2e `:261-272`
  (`PerTenantToken`).
- [S4b-1] Verifier helpers: one key plus a bot list.
  - `minting.rs` `verifier`;
  - tcp `verifier`, `bound_jwt` and `bound_two` (`:117-165`);
  - http `verifier` and `bound_with` (`:55-115`);
  - http `a_window_with_a_token_for_another_company_...` (`:419`) signs beta's token with the one key;
  - e2e `PerTenantToken` returns `UnknownBot`;
  - `issue.rs` `verifier()` (`:103-115`).
- [S4b-2] Token builders write `bot` instead of `iss`: `minting.rs` `claims_json`, tcp `token` (`:103`) and http
  `token` (`:41`). The other jwt.rs tests are untouched. `a_malformed_token_...`'s `{"iss":"acme"}` case is still
  refused.
- [S4d] The e2e scope closures (`:199, 337`) mirror `fact_scope`, so their comments stay true.
- [S4e] whatsapp `account()`/`shard()` and `two_tenants_on_one_endpoint_...` (one secret, two numbers); http
  `whatsapp()` (`:590-606`); factory `each_whatsapp_number_reaches_its_bot` (`:1359`, reads `Number`).
- Untouched: testkit (its only session ids are fixture-local `fx-*`, `fixtures.rs:450`), every admin test, the
  `seen.rs` tests and the `recall_eval` tests.

**New:**
- [S4b-1] jwt.rs: `the_bot_is_looked_up_only_after_the_signature` (wrong key plus unknown bot → `BadSignature`)
  and `refusing_all_refuses_a_well_signed_token`.
- [S4b-1] factory: `one_key_set_verifies_every_web_bots_token_and_refuses_a_closed_bots`.
- [S4b-2] jwt.rs: `a_token_without_a_bot_claim_is_refused` (an `iss`-only token → `Malformed`),
  `a_bot_claim_holding_a_separator_is_refused` and `an_iss_claim_is_ignored`.
- [S4c] `cli::terminal_session_starts_with_its_bot`; components-std
  `a_desktop_line_before_any_terminal_line_lands_on_the_given_session` (if 0.7 is yes).
- [S4d] factory:
  - `fact_scope_drops_the_bot_segment` (`sales/web/u1` → `web/u1`, `local/shared/a/b` → `shared/a/b`, `try-x` →
    `try-x`);
  - `a_fact_one_bot_writes_is_read_by_another_for_the_same_customer` (one SQLite store; `put_fact` under the
    sales scope, `facts` under the returns scope).
- [S4e] whatsapp: `two_bots_numbers_give_one_customer_one_subject`. If 0.6 is no, it is written in S4d over two
  accounts that share a salt.

## 6. Commits, in order. Each passes `node scripts/verify.mjs` and ends on a commit.
Gates use `--target-dir ../t-s4 -j 8`. Pre-read counts are lines read before the first edit, by range; tests are
read one at a time while editing. Each commit also updates plan §8 and `docs/plans/README.md`.

**S4a: mechanical rename (the section 3 table).** Net about 0. Pre-read about 250 lines.
- Read: `channel-hub/src/tenant.rs` (127 lines), `queues.rs:30-66`, `platform.rs:28-40`, `vocabulary.rs:11-18`,
  `factory.rs:80-100`.
- Steps: `git mv` the hub module, then rename each table row by grep and edit. `cargo check --workspace --tests`
  after each crate.
- Tests: the section 5 items tagged [S4a].
- Docs: `channel-hub/src/lib.rs:1-57`, and the `identity/src/lib.rs` table.
- Gate: `cargo test -p ns-channel-hub -p ns-channel-tcp -p ns-channel-http -p ns-identity`, then
  `cargo test -p ns-app`.
- Catches: a missed call site, or a Display string a test asserts.

**S4b-1: one key set; `iss` still names the bot.** Net about +20. Pre-read about 420 lines.
- Read: `jwt.rs:1-165`, `vocabulary.rs:46-67`, `minting.rs`, `issue.rs:95-115`, `factory.rs:170-250`,
  `cli.rs:536-550`, tcp `wire.rs:117-165, 704-760`, http `wire.rs:55-115, 419-437`, `e2e.rs:255-280`.
- Steps: identity first (`cargo test -p ns-identity`), then `serve_resolver` and `signing_keys`, then the helpers.
- Tests: the section 5 items tagged [S4b-1].
- Gate: `cargo test -p ns-identity -p ns-channel-tcp -p ns-channel-http`, then `cargo test -p ns-app`.
- Catches: a token for a closed bot accepted, or the bot read before the signature.

**S4b-2: the claim moves from `iss` to `bot`.** Net about +30. Pre-read about 200 lines.
- Read: `vocabulary.rs:25-40`, `jwt.rs:96-127`, `issue.rs:36-82, 117-160`, `resolvers.rs:14-28`,
  `cli.rs:536-550`, the tcp and http `token` helpers.
- Tests: the section 5 items tagged [S4b-2].
- Docs: `connecting-clients.md:86, 148, 220`; `config.example.toml:178`; `examples/serve-config.toml:33`;
  `examples/web-chat.html:20`.
- Gate: as S4b-1.
- Catches: an old `iss`-only token accepted, or a bot claim escaping its segment.

**S4c: every session starts with its bot.** Net about +30. Pre-read about 350 lines.
- Read: `resolvers.rs:30-80`, `main.rs:150-195`, `cli.rs:98-132`, `tenant.rs:355-400, 2020-2045`,
  `e2e.rs:167-232`, `desktop_channel.rs:70-130`, `factory.rs:515-527`.
- Steps:
  1. the shared resolver's prefix;
  2. `cli::terminal_session(bot, session)`, used in `main.rs` and not inside `Mode::Cli`, so `recall_eval`'s
     `Mode::Cli { session: SESSION }` and its loads (`:1297, 1427, 2436, 4046`) are untouched;
  3. `session_prefix` always `Some`, deleting `filter_by_bot` and the S3d comment and `shortcut:`
     (`tenant.rs:357-362`);
  4. `WithDesktop::spawn(.., session)`;
  5. the test literals.
- Tests: the section 5 items tagged [S4c].
- Docs: `connecting-clients.md` (shared-auth session shape, terminal ids); `config.example.toml:169` (the filter
  now applies to every bot).
- Gate: `cargo test -p ns-identity -p ns-channel-tcp -p ns-components-std`, then `cargo test -p ns-app`.
- Catches: a session no bot mines, or a desktop line on a session the terminal does not hold.

**S4d: facts by customer.** Net about +50. Pre-read about 150 lines.
- Read: `factory.rs:585-600`, `config.rs:1830-1842`, the provenance grep from section 4, `e2e.rs:195-201, 335-339`.
- Tests: the section 5 items tagged [S4d].
- Docs: `connecting-clients.md` (what bots share); plan §4 (digests).
- Gate: `cargo test -p ns-app`.
- Catches: one bot not seeing another's fact about the same customer, or two customers sharing a scope.

**S4e: one WhatsApp account (only if 0.6 is yes).** Net about -30. Pre-read about 320 lines.
- Read: `whatsapp.rs:1-175, 295-360`, `factory.rs:300-362, 1359-1400`, http `wire.rs:588-606`.
- Tests: the section 5 items tagged [S4e].
- Docs: the `whatsapp.rs:12-17` paragraph ("a secret proves one account") goes.
- Gate: `cargo test -p ns-channel-http`, then `cargo test -p ns-app`.
- Catches: one customer getting two subjects across bots, or a number routed to the wrong bot.

## 7. Risks and unverified points
- **Security paths touched:**
  - token verification order and claims (S4b-1, S4b-2);
  - shared-auth session naming (S4c);
  - fact sharing across bots (S4d). It is per customer, on purpose. A WhatsApp customer and a web user stay apart,
    because the channel is in the scope;
  - the WhatsApp signature check (S4e).
- **Old data.** Tokens minted before S4 are refused as `Malformed` from S4b-2. Facts stored under full session ids
  become unreachable rows, so deleting the test store is simplest. Old `cli` and shared sessions are not mined.
- **Checked:** no app test runs an evolution pass over a `load_bots` config.
  - `run_report` is called only by `cli::evolve` (`cli.rs:337`), which no test calls.
  - The `pass_config` tests in `config.rs` parse `AppConfig` directly, so their `session_prefix` stays `None`.
- **Not checked:**
  - whether a fact's provenance is ever resolved against the reading session (section 4);
  - whether any admin test reaches `serve_resolver` or `Identity.tenant`. The grep says no.
- Nothing was compiled.
