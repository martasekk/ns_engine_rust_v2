# Review: docs/plans/2026-12-09-conversations.md

Reviewed against `lane2` at `929c7f7` (D6 landed). The plan exists only in commit `8090206` on `one-process`, a
docs-only commit on top of `929c7f7`, so the code read here is the code the plan describes. Nothing was built or run.

**Verdict: approve with changes.** The id scheme is sound. No id that exists today changes scope, and I found no way
for one customer's or one bot's token to reach another's conversation. Three things must change before K1:
- the plan ignores the flows' own `write_scope`;
- hazard 4 understates what one customer can take from a bot;
- nothing tests that the new resolver keeps the loopback rule.

## MUST-FIX

**M1. "Facts carried over" overrides a scope the flow format already declares, and the owner is not told.**
- Every flow action carries `write_scope`, one of `Turn | Flow | Conversation | User` (`crates/core/src/flow.rs:26-33`).
  The doc line says "Stored as written; v2 does not act on it yet", and `docs/flows-spec.md:10-13` says the same.
  Every flow in the repo's tests and examples writes `"write_scope": "conversation"` (`crates/core/tests/flow.rs:73`,
  `flow_set.rs:18`, `app/src/admin/try_chat.rs:1934`).
- Plan 3b makes every fact customer-wide. A flow then treats a detail as filled when its key exists in the scope
  (`crates/engine/src/turn/run.rs:1403-1405`).
- Failure: a customer opens conversation c2 for a second order. `order.number` from c1 is already "filled", so the
  bot does not ask for it. The chat-elements form for missing details is not offered either. The bot then acts on the
  old order. Opening a new conversation usually means a new topic, so this will be the common case, not an edge case.
- The plan mentions this only as "a detail filled in one conversation counts as filled in the others" (3b). It names
  neither the stale-detail risk nor the existing `write_scope`.
- Fix:
  - Add an owner question with two options.
    - (a) As drafted: every fact is customer-wide, and `write_scope` stays unread.
    - (b) Facts written under `write_scope = conversation` (or `flow`) are kept per session. Only `user` facts are
      carried over. For example, `scope_for` returns the session scope for those writes, and the flow's filled-check
      reads both scopes.
  - (b) needs an engine change and its own step. If the owner picks (a), say plainly in 1 and 3b that an old
    conversation's order number, email and so on are reused without being asked again.

**M2. Hazard 4 is wrong about the limit: one customer can hold every turn slot of a bot, not "up to 20 of the
shard's".**
- The real bound is per bot. `serve_worker_slots` defaults to 4 (`crates/settings/src/config.rs:1621-1622`,
  `1641-1643`). A turn takes its bot's permit first, then the shard's (`crates/engine/src/dispatch.rs:95-112`).
- Today one customer is one session per bot, so they hold one turn at a time (`dispatch.rs:1`). With 20 open
  conversations, 4 busy ones hold all 4 of the bot's slots. The 64-row per-customer cap keeps them busy: 64 turns at
  several seconds each.
- Failure: every other customer of that bot waits while one verified token works through its 64 messages. This is
  new: no token can do it today.
- Q4 recommends "no per-customer running-turn limit". That recommendation rests on the wrong bound.
- Fix:
  - Rewrite hazard 4 and Q4 with the per-bot number.
  - Recommend one of these:
    - (a) A per-owner running-turn limit. In the dispatcher it is an engine change with its own step. In the hub's
      session pump, it means holding back a row whose owner already has N rows queued.
    - (b) Until (a) exists, an open-conversation cap below `serve_worker_slots` (for example 3).
  - Either way, the owner must decide this knowing the real consequence.

**M3. Nothing tests that `ConversationResolver` keeps the loopback rule, and the trait's default is the unsafe one.**
- `IdentityResolver::loopback_only` defaults to `false` (`crates/identity/src/vocabulary.rs:83-85`).
- `[http] listen` is checked only at bind, through the resolver it is given (`crates/channel-http/src/server.rs:135`,
  `139`, `178`). `factory::check_serve_address` covers `[serve] listen` only.
- K6b gives both listeners the wrapper instead of `ServeAuth` (`app/src/serve.rs:264`, `279`). The plan says the
  wrapper's `loopback_only()` and `describe()` delegate, but no step tests it.
- The two existing tests of the rule bind with `ServeAuth` directly (`app/src/serve/auth.rs:225`, `300`), so they
  would not notice a wrapper that does not delegate.
- Failure: a wrapper that forgets the override compiles and passes every listed test. It then lets the shared token
  bind a public `[http]` address. This is the hole the one-process review's S2 closed.
- Fix:
  - K4: a test that `ConversationResolver` over a loopback-only inner is loopback-only, with the same `describe()`.
  - K6b: rerun `shared_auth_on_a_public_http_address_is_refused_at_bind_with_no_web_bot` with the wrapped resolver,
    built the way serve builds it.

## SHOULD-FIX

**S1. K3b's cap test cannot fail for the right reason.**
- The listed test is "the 65th unfinished message over two conversations is refused". Two conversations at 32 each
  are 64 rows. The 65th goes to one of them, and the per-session cap of 32 refuses it (`Busy`,
  `crates/channel-hub/src/inbox.rs:186`). The per-customer cap never decides it.
- A `take_in` that never applies the new cap passes this test.
- Fix: use three sessions (the default plus c1 and c2 at 32 + 32 + 1), and assert `CustomerBusy`, not merely "refused".

**S2. K3a lists four `impl Inbox` test doubles. There are five.**
- Missed: `crates/channel-hub/src/missed/tests.rs:51` (`impl Inbox for Missed`).
- The `SessionInbox` reference is `wire.rs:1833`, not `:1828` (`:1785` is the struct).
- Fix: list all five, and put `channel-hub/src/missed/tests.rs` in K3a's crate column.

**S3. `SessionId::masked` stops masking a phone-number `sub` once a conversation is appended.**
- `masked` looks only at the last segment (`crates/core/src/event.rs:15-31`). Today `sales/web/420777123456` prints
  as `sales/web/…3456`. As `sales/web/420777123456/c2`, the last segment is `c2`, so the whole id is printed.
- Section 2 lists `masked` as "fine with a 4-part web id". It is not, for any company whose `sub` is a phone number.
  The customers draft keys contacts by subject, so that company is likely.
- Fix: in K1, mask the `sub` of a 4-part web id (through `web_owner`), with a test.

**S4. "Closed" is not enforced where messages are taken in, so a close can leave a live window.**
- The registry is read once, at the hello (3d). `take_in` never reads it (`inbox.rs:142-212`).
- `release_session` ends only the sinks that exist at that moment.
- Race 1: a window's hello resolves (`Open`) → the close route sets `closed` and releases (no sink yet) → the window
  attaches (`crates/channel-http/src/chat.rs:108-119`, the same in `listener.rs:293-302`). That window then talks on
  the closed conversation until it disconnects.
- Race 2: a `POST /v1/messages` resolved before the close stores its message after it.
- Race 3: an in-flight POST whose sink is released answers `503` (`messages.rs:122-124`), which says "retry", for a
  message that was stored and will be answered.
- Hazard 5 says "one sent after the release is refused at the next hello". That holds only for windows already
  attached.
- Fix: one of these:
  - The hub keeps a set of released sessions, which `attach` checks under the sinks lock.
  - `take_in` refuses a session `release_session` has marked.
  - Re-check `state` after `attach` and drop the sink if it is closed.
- Answer a released POST with the stored message's id, not a bare `503`. Add hazard 5's test (close with a waiting
  row) to K5b; it is in no step's test list now.

**S5. The per-customer 64 is not a bound under concurrency, and the plan inherits the shortcut without saying its
size.**
- D3's comment bounds the overshoot as "one person's few windows" (`inbox.rs:182-185`).
- With conversations, one customer can have 21 sessions and any number of concurrent `POST`s (each resolves and
  takes in on its own). The overshoot is bounded only by `max_connections`.
- Fix: preferred, a store call that counts both caps and inserts under the one connection lock, in one
  transaction. For example `Inbox::receive_session(message, session_cap, owner_cap) -> Stored | SessionFull |
  OwnerFull | Retry`. This also removes D3's shortcut. Otherwise, state the real bound in 3f.

**S6. The query-plan test for `unfinished_under` would pass a plan that reads every session row of the bot.**
- `customer = ?o OR (customer >= ?o||'/' AND customer < ?o||'0')` may be planned as a `SEARCH` on the
  `(platform, bot)` prefix alone, which walks every customer's rows.
- The repo's existing check only rejects lines starting with `SCAN` (`crates/memory-sqlite/src/inbox.rs:2353`).
- Fix:
  - Write it as one range with an exact filter: `customer >= ?o AND customer < ?o||'0' AND (customer = ?o OR
    substr(customer, length(?o)+1, 1) = '/')`.
  - Assert that the plan line names `customer>? AND customer<?`.
  - The range bounds themselves are right: `/` (0x2F) to `0` (0x30) excludes `u1.x`, `u1-x` and `u1x`.

**S7. The 200-in-all cap is a permanent lockout, and Q4 does not say so.**
- Closed rows count and are never deleted (3c). Deletion is the customers plan's erase, which is not built.
- A customer who has started 200 conversations over the years can never start another. A support customer who
  opens one conversation per issue gets there.
- Fix: say it in Q4. Recommend that only open conversations are capped, with the total kept as a sanity bound in the
  thousands, or that closing old rows past N is allowed.

**S8. K6b's e2e test of carried-over facts tests the test, not serve.**
- `app/tests/e2e.rs` cannot call `factory::fact_scope` (it is `pub(crate)`). The plan says the new e2e tests use
  `SessionId::web_owner`, which means writing the cut again inside the test (as `e2e.rs:198-204` does today).
- Fix: drive the fact assertion through `factory::scope_mapping(true)` in a `factory.rs` unit test (K6a). Keep the
  e2e for the registry and the crash recovery only. Or export the mapping for tests.

**S9. An empty `"conversation": ""` is refused with a 404, unlike every other optional field here.**
- An empty client id counts as none (`inbox.rs:165`), and so does an empty shared session (`resolvers.rs:60-65`).
- Under 3d, `""` fails `valid_claim` and the client gets `UnknownConversation`.
- Fix: say which you want. I recommend treating empty as absent, with a test.

## NOTES

- **Claims checked and true:**
  - `session_id` and `valid_claim` (`vocabulary.rs:116-127`); jwt.rs:150, issue.rs:57.
  - Hs256 ignores `session`; the shared id takes `/` with no charset check (`resolvers.rs:15-23`, `60-75`).
  - `Hello` does not deny unknown fields.
  - `messages.rs:57-84`; `PostMessage` (`wire.rs:212-224`); reply frames carry the session (`wire.rs:69-85`).
  - `OPTIONS` allows `GET` (`server.rs:299-305`); close 4001 (`ws.rs:190-192`).
  - `take_in` ids and the cap (`inbox.rs:43`, `142-212`).
  - The inbox table, index, `UNFINISHED`, `UNDELIVERED` and `TRIM_SESSIONS` (`memory-sqlite/src/inbox.rs:67-89`,
    `170-186`).
  - `fact_scope` and `scope_mapping` (`factory.rs:1155-1171`) and their tests (`2156-2176`).
  - The test chat's `{bot}/try/{chat}` (`try_chat.rs:323-331`), with chat ids limited to `[A-Za-z0-9_-]`
    (`try_chat.rs:294`).
  - The evolution prefix (`pass.rs:765-770`, `bots.rs:232`, `323`); digests under `global` (`config.rs:1873-1879`).
  - The WhatsApp, Telegram and terminal builders.
  - The 11 `Hello` literals are exactly the ones listed. Each only gains `conversation: None`, and no assertion reads
    a `Hello`.
  - `Denied` is never matched exhaustively, so the new variants break nothing.
- **No existing id changes scope.**
  - Bot ids are `[A-Za-z0-9_-]` (`crates/settings/src/bots.rs:59`), so no bot id holds `/`.
  - Test-chat ids hold no `/`.
  - Shared ids, `/` included, have `shared` as their second segment, so `web_owner` is `None` for them.
  - The only `web` builder outside tests is `nsidentity::session_id`. Its `sub` has no `/`, so no stored `web` id has
    4 parts.
- **Security, checked and fine:**
  - The owner key holds the bot, so an `acme` token can only name `acme/web/{sub}/…`.
  - A retried `message_id` is `{session}:c:{id}`, looked up by `(platform, message_id)` (`inbox.rs:166-181`), so it
    cannot reach another conversation's outcome.
  - Missed replies are read by exact session (`memory-sqlite/src/inbox.rs:965-1000`).
  - The swap underneath (`ServeAuth`) is untouched.
  - A removed bot's token is refused once the swap succeeds. If the swap fails, the old resolver is kept
    (`runtimes.rs:562-578`). In that case `/v1/conversations` would still open registry rows for a removed bot,
    because those routes, unlike `take_in`, never ask the hub for a queue. Harmless, but consider checking
    `hub.sender_for(bot)` in the routes.
  - Sequential `c{n}` ids leak only the caller's own count.
- **Pre-existing, found while checking, outside this plan:**
  - `sub` may contain `:` (`valid_claim`), and the client id is unchecked. So `{session}:c:{client}` can collide
    across two customers: sub `u1` with client `z:c:w`, and sub `u1:c:z` with client `w`, both give
    `acme/web/u1:c:z:c:w`.
  - `outcome` then answers the second customer with the first one's saved reply (`memory-sqlite/src/inbox.rs:923-
    963` reads the reply from the row's own `customer`).
  - This needs the company to issue a `sub` containing `:c:`. Restrict the client id (no `:`) or encode it, in the
    one-process plan.
- **The `Denied` doc says a variant is never told to a caller** (`vocabulary.rs:44-50`). Q6 tells
  `UnknownConversation`. Update the doc in K4 and say that variant comes only after the token was verified.
- **Q12 consequence:** under the shared token (loopback development) conversations cannot be tried at all, including
  from the K7 picker in the example page. Tell the owner.
- **Types:**
  - The port's `owner` is an untyped string. The rules want ID newtypes, so use `SessionId` or a `CustomerKey`.
  - Let `ConversationId` validate its own shape (`c[1-9][0-9]*`) in core, so `in_conversation` cannot build a
    5-part id from an unchecked string. `valid_claim` in identity would not be needed for it.
- **`list`'s last activity:** `MAX(at)` reads every event of each session, because `at` is not in the key
  (`memory-sqlite/src/lib.rs:384-393`). `SELECT at FROM events WHERE session_id = ? ORDER BY id DESC LIMIT 1` is one
  key read.
- **Step shape:**
  - K3b bundles the cap with `Hub::release_session`, which only K5b uses. Move it to K5b.
  - K2 also edits `memory-sqlite/src/lib.rs` (`mod` and `open()`).
  - K6a (app) may land before the K5 library steps. That is harmless but out of the usual order.
  - The one-process plan's C1-C4 are still to come and edit `serve.rs`. "After D5 and D6" should also say which of
    K6b and C1-C4 rebases on the other.
- **Stale references, written at `b4ceb6d`:**
  - `chat.rs:193` is now `:199`.
  - `listener.rs:280/292/301/355` are now `:281/293/302/362`.
  - The examples are `crates/channel-http/examples/web-chat.html` and `desktop-client.py`, not `examples/`.
  - The plan's own header still says "when adopted it becomes docs/plans/2026-12-09-conversations.md". It already is,
    with its index row.
- **K7:** the page draws with `textContent` (`web-chat.html:15`). Keep that for client titles. Also say whether a
  title may hold control characters or newlines.
- **A K4 test needs care:** with per-owner ids, "another owner's conversation" is just an unknown id. The test must
  make sure the token's own owner has no conversation with that number, or it proves nothing.

## NOT CHECKED

- The Telegram Bot API on private-chat topics (3h, Q8).
- Whether a released window's TCP or WebSocket close (no close frame, `chat.rs:287-291`) makes the example page
  reconnect and then show 4004 as intended.
- SQLite's actual query plans for `unfinished_under` and the registry statements (no build or run).
- The customers draft beyond `2026-12-08-customers-draft.md:150-160` and `380-395`.
- `docs/connecting-clients.md` and `desktop-client.py` beyond their first lines.
