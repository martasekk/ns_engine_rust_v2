# Conversations owned by the customer: several threads with one bot, facts shared

**9 Dec, later: the owner said to continue with the build without answering Q1-Q19 one by one. It is built on every recommendation, Q14 (b) included: facts about the customer carry over, the details a flow collects stay in their conversation. Each answer is still the owner's to overturn; the progress table at the end records what was built.**

Drafted 9 Dec 2026 on branch `one-process` from the owner's two decisions of 9 Dec: "make conversations owned by the
customer" and "I want facts carried over". **Independent review 9 Dec: approve with changes**
(`2026-12-09-conversations-review.md`, 3 must-fix, 9 should-fix). **Revised to it the same day; waits for the
owner's answers** (Q1-Q19, section 7). Line references re-read at `071aa71` (C1 landed; C1b-C4 in progress). Read
only; no build or test was run for it.

## 0. What the review changed

Every must-fix and should-fix finding was checked against the code at `071aa71`. All hold except M1's proposed
mechanism, which the code cannot carry (below). Where each one is answered:

| Finding | Where it is answered |
|---|---|
| M1 "facts carried over" overrides `write_scope` | 3b rewritten: customer facts and conversation facts, Q14; step K8. The finding's (b) does not work as written, see below |
| M2 one customer can hold every turn slot of a bot | Hazard 4 rewritten with `[engine] serve_worker_slots`; Q15 (per-customer turn limit); step K9 |
| M3 nothing tests the wrapper's loopback rule | K4's test list; K6b reruns the bind test with the wrapped resolver |
| S1 the cap test cannot fail for the right reason | K3b: three sessions, 32 + 32 + 1, asserts `CustomerBusy` |
| S2 five `impl Inbox` doubles, not four | K3a lists all five, `channel-hub/src/missed/tests.rs` included |
| S3 `masked` stops masking a phone-number `sub` | 3a; K1 masks the `sub` of a 4-part web id, with a test |
| S4 "closed" not enforced at take-in | 3e "Closing races": the hub's released set, checked by `attach` and `take_in`; a released `POST` answers 409 with its message id (Q19); hazard 5's test in K5b |
| S5 the 64 is not a bound under concurrency | 3f: one store call counts both caps and inserts in one transaction (`Inbox::receive_capped`, Q18); D3's shortcut goes with it |
| S6 the query plan could walk every session row | 3f: one range plus an exact filter; K3a asserts the plan names `customer>? AND customer<?` |
| S7 the 200-in-all cap is a permanent lockout | Q4: only open conversations are capped; the total is a sanity bound of 10 000 |
| S8 the e2e fact test tests the test | K6a/K8 carry the fact assertions as unit tests on the real code; K6b's e2e keeps the registry and crash cases only |
| S9 `"conversation": ""` refused with 404 | 3d: empty is absent, as every other optional field (Q17) |
| Note: `Denied` doc says never told | K4 updates the doc: `UnknownConversation` comes only after the token was verified |
| Note: Q12 consequence | Q12 now says conversations cannot be tried under the shared login, the K7 picker included |
| Note: typed owner, validated `ConversationId` | 3a, 3c: the port's owner is a `SessionId`; `ConversationId::parse` accepts `c[1-9][0-9]{0,18}` only |
| Note: `MAX(at)` reads every event | 3c: last activity is one key read, `ORDER BY id DESC LIMIT 1` |
| Note: step shape | `release_session` moved to K5b; K2 names `lib.rs`; section 5 says which steps wait for C4 |
| Note: removed bot's routes | 3e: the routes answer 503 when `hub.sender_for(bot)` is `None` |
| Note: K7 titles | 3c: no control characters (newlines included), drawn with `textContent` |
| Note: K4 "another owner's" test | K4: the token's own owner is given no conversation with that number |
| Note: retry-id collision (`sub` with `:c:`) | **Fixed outside this plan**: an injective message-id encoding in `Hub::take_in` is being built now. Not planned here; K3b rebases on it |
| Note: stale references | Refreshed throughout (examples are under `crates/channel-http/examples/`) |

**Where the revision does not follow the review: M1's option (b).** The review proposes keeping facts "written under
`write_scope = conversation`" per session. No fact is written under an action's `write_scope`:
- `write_scope` sits on an action (`core/src/flow.rs:26-34`, `:44`) and is "stored as written; v2 does not act on
  it"; an action's `writes` are not stored either (`flow.rs:1-4`).
- The facts that fill a flow's details are written by the model's `remember_fact` (`engine/src/turn/builtins.rs:267`)
  and by a details form (`remember_answer`, `:791`), both under the turn's one scope. Neither knows an action.
- Every shipped flow marks every action `conversation`, including `triage`'s `look_up_customer`, whose only detail is
  `customer.email` (`crates/admin/src/sample_flows/*.json`). Read literally, (b) would keep the email per
  conversation too, and nothing about the customer would carry over.

So the split is made by fact key instead (3b): a key a flow asks for as a detail belongs to the conversation, unless
it is about the customer. That keeps the review's intent and the owner's "facts carried over".

## 1. What the owner gets

- A verified web customer can have several conversations with one bot. Each has its own log, order, rolling summary,
  flow position, inbox rows and missed replies.
- **Facts (Q14, recommended split):** what the bot knows about the customer (who they are, their email, name,
  preferences, anything they said about themselves) is one set, shared by every conversation and, as since S4d, by
  every bot. The details a flow is collecting (the order number, a pickup date, a return reason) stay in the
  conversation they were given in, so a new conversation asks for them again.
- The server mints each conversation's id and keeps a list of who owns which. A client proves who it is with its
  token and names a conversation; it can only reach its own. A token for bot A cannot reach bot B's.
- A client can list, start and close conversations (`/v1/conversations`) and attach to one: the window's hello, the
  socket's hello and `POST /v1/messages` take an optional `conversation`. Left out (or empty), it is the conversation
  the customer has today, so existing clients and stored data work unchanged and nothing migrates.
- Bounds: 20 open conversations per customer per bot (Q4); 64 unfinished messages per customer beside 32 per
  conversation; one running turn per customer per bot (Q15), so one customer cannot take the bot from others.
- Unchanged: WhatsApp (one conversation per number), Telegram (one per chat; topics are a later plan, Q8), the
  shared-token login `{bot}/shared/{session}`, the terminal, the test chat.

## 2. Where things stand (read 9 Dec at `071aa71`)

**Identity.** `nsidentity::session_id(bot, sub)` builds `{bot}/web/{sub}` (`identity/src/vocabulary.rs:116-118`), the
only builder of a `web` id outside tests. `valid_claim` (`:122-127`) allows `[A-Za-z0-9_.:-]{1,64}`, no `/`; the
verifier (`jwt.rs:150`) and minting (`issue.rs:57`) apply it, so no stored `web` id has more than three parts.
`Hello { token, session }` (`vocabulary.rs:105-109`) does not deny unknown fields. `Hs256Verifier` ignores `session`
(`resolvers.rs:14-28`, pinned at `:124-133`); `SharedTokenResolver` makes `{bot}/shared/{client's name}`, `/`
allowed (`:50-75`), and is loopback-only (`:78`). `IdentityResolver::loopback_only` defaults to `false`
(`vocabulary.rs:83-85`). `Denied`'s doc says no variant is told to a caller (`:44-50`).

**Ways in.** Window: parse `Hello` (`channel-http/src/chat.rs:97`), resolve (`:108`), attach (`:119`), `take_in`
(`:199`); its writer ends when the sink is released (`:288-291`). Socket: `channel-tcp/src/listener.rs:281`, `293`,
`302`, `362`. `POST /v1/messages`: `Hello` from the bearer and `body.session` (`messages.rs:57-60`), resolve (`:61`),
attach (`:78`), `take_in` (`:84`); a released sink answers `503` (`:124`). `PostMessage`: `wire.rs:213-224`. Routes:
`server.rs:292-316` (`OPTIONS` allows `GET`, `:297-298`). `[http] listen` is checked only at bind, through the
resolver given (`server.rs:134-139`, `check_address` `:167-184`). Close 4001 is "hello not accepted"
(`ws.rs:190-192`); the example page reacts to it (`crates/channel-http/examples/web-chat.html:239-243`), sends
`{token}` only (`:220`) and draws with `textContent` (`:15`). Reply frames carry the session id (`wire.rs:69-85`).

**Hub.** Sinks keyed by `SessionId` (`channel-hub/src/hub.rs:29`; `attach`, `outbound.rs:103`; a `SinkHandle`
removes its own entry on drop, `:78`). `take_in` (`inbox.rs:142-212`) mints `{session}:h:…` or `{session}:c:{client}`
(`:165-173`, being replaced by the separate injective encoding) and caps a session at `UNFINISHED_CAP = 32` (`:43`)
by a count then a store (`:182-199`, a `shortcut:`). `channel-hub` depends on `ns-core` only.

**Store.** One SQLite file behind one `tokio::sync::Mutex` (`memory-sqlite/src/lib.rs:8`). Events keyed
`(session_id, id)` with `at` outside the key (`lib.rs:384-393`). Facts keyed by a scope string. Inbox session rows use
platform `session`, `customer` = the whole session id (`inbox.rs:67-90`, index `inbox_conversation (platform, bot,
customer, id)`; `TRIM_SESSIONS` `:170`, `UNDELIVERED` `:178`, `UNFINISHED` `:184`; `impl Inbox` `:691`; the query-plan
check rejects lines starting `SCAN`, `:2353`).

**Engine.** Flow state, summaries and pending confirmations live in the session's log. Facts are read and written
under `scope_for(session)` (`engine/src/turn/run.rs:43`, `memory.rs:128`). A flow's detail is filled when its fact
key exists in that scope (`core/src/flow.rs:593-597`, `offer` `:889-902`; read at `run.rs:1304-1311`, `1396-1420`,
`1500-1506`); a handoff's `forget` forgets in the same scope (`run.rs:1236-1257`). The sample flows' details:
`customer.email`, `order.number`, `pickup.date`, `return.reason`, `return.resolution`. The facts block always shows
keys under `pinned_prefixes` (default `["user."]`, `config.example.toml:241`). Serve writes digests under `global`
(`settings/src/config.rs:1873-1879`, a `shortcut:`), so it has no cross-conversation recall. **Turn slots:** a turn
takes its bot's permit, then the shard's (`engine/src/dispatch.rs:95-136`, `700-724`); a bot has `[engine]
serve_worker_slots`, 4 by default (`settings/src/config.rs:1621-1622`, `1641-1643`), the process 16
(`shard_worker_slots`, `:1629-1630`). One session runs one turn at a time (`dispatch.rs:1`).

**The scope cut.** `nssettings::bots::fact_scope` drops the first segment, `sales/web/u1` → `web/u1`
(`settings/src/bots.rs:32-40`), re-exported by `app/src/factory.rs:1165` and used by `scope_mapping` (`:1155-1161`)
and by the test chat's `scope_of` (`crates/admin/src/try_chat.rs:418-420`; sessions `{bot}/try/{chat}`, `:412-414`,
chat ids `[A-Za-z0-9_-]`, `:384`). Its tests (`factory.rs:2148-2172`) pin `local/shared/a/b` → `shared/a/b`.
`app/tests/e2e.rs:198-204` and `339-345` keep their own copies of the cut.

**Everything else that reads a session id**, fine with a 4-part `web` id except `masked`: the evolution prefix
`{bot}/` (`evolution/src/pass.rs:765`, `settings/src/bots.rs:242`, `333`); `write_session_digests`
(`evolution/src/consolidate.rs:53`); WhatsApp and Telegram builders (`whatsapp.rs:209`, `telegram.rs:299`); the
terminal (`app/src/cli.rs:139`). Bot ids are `[A-Za-z0-9_-]` (`settings/src/bots.rs:69`). `SessionId::masked`
looks only at the last segment (`core/src/event.rs:15-31`), so `sales/web/420777123456/c2` would print whole.

## 3. Design

### 3a. Three ids, one session id

The customer is `(bot, sub)` from the token; the conversation is a server-minted id; the channel (`Via`) stays a
column of the inbox row and never splits a conversation (the one-process plan's M5).

- Session id of conversation `c3`: `{bot}/web/{sub}/c3`. The default conversation keeps `{bot}/web/{sub}`.
- The shape moves to `ns-core` (Q1), new `core/src/conversation.rs`: `ConversationId` with `parse(&str) ->
  Option<Self>` accepting `c[1-9][0-9]{0,18}` only; `SessionId::web(bot, sub)`; `SessionId::web_owner(&self) ->
  Option<SessionId>`, `Some("{bot}/web/{sub}")` for a 3- or 4-part `web` id, `None` for every other kind and for 5
  parts; `SessionId::in_conversation(&self, &ConversationId) -> Option<SessionId>`, `Some` only on a 3-part `web` id.
  `nsidentity::session_id` keeps its signature and calls `SessionId::web`.
- **The owner** is the customer's default session id, `{bot}/web/{sub}`, typed `SessionId`. It holds the bot, so
  every registry lookup is per bot by construction.
- **`masked` (S3):** for a 4-part `web` id it masks the `sub` and keeps the conversation: `sales/web/…3456/c2`.

### 3b. Facts: the customer's and the conversation's (M1, Q14)

Which facts belong where:
- **The customer's, shared by every conversation and every bot:** who they are (`user.*`, `customer.*`: name, email,
  phone), preferences, and anything else they told the bot about themselves that no flow asks for as a detail.
- **The conversation's:** the details a flow of this bot asks for (a role's fact key, `FlowDef::roles` values), unless
  the key is under `customer.` or `user.`. In the sample flows: `order.number`, `pickup.date`, `return.reason`,
  `return.resolution`. That is "the order we are talking about" and the inputs of a flow in progress.

**As built (K6a, K8; the text below is the plan as drafted):** a conversation's own scope is `web/{sub}/{bot}/{c}`, not the session id, and the engine learns which customer scope it belongs to from the session it serves (`conversation_facts::Routes`). `customer_scope` was never used and was deleted on 9 Dec (review fix F7). The idle learning pass consolidates over the store itself, not over this view (F6).

Mechanism, recommended, the smallest that makes a new conversation not reuse an old order number:
- `fact_scope` gives a 4-part `web` id its whole session id as scope (`sales/web/u1/c3`, unique: conversation ids are
  per bot, so `web/u1/c3` would merge `sales`'s c3 with `returns`'s). Every other id keeps today's scope, the default
  conversation's `web/u1` included. **Nothing migrates.**
- New in core: `nscore::conversation::customer_scope(scope) -> Option<&str>`, `Some("web/u1")` for a scope shaped
  `{bot}/web/{sub}/{c}`, else `None`; and `CUSTOMER_KEY_PREFIXES = ["customer.", "user."]` (Q16).
- New in the engine, crate-private: `ConversationFacts`, a wrapper of the `MemoryStore` port that `Engine::new`
  (`engine/src/turn/mod.rs:87`) puts around `parts.memory`, given the conversation keys of its own flows. On a scope
  with `customer_scope` `None` it passes everything through, so the default conversation, the terminal, the test
  chat, WhatsApp and Telegram behave exactly as today. On a conversation scope `S` with customer scope `P`:
  - `facts(S, prefix)`: `S`'s facts, plus `P`'s whose key is not a conversation key. A default conversation's
    `order.number` (stored in `P`) is therefore not seen by c3.
  - `put_fact`, `forget_fact`, `fact_history`: a conversation key goes to `S`, any other key to `P`.
  - `search_facts`, `search_facts_hybrid`: `S`'s hits, then `P`'s non-conversation hits, cut at `k`. `shortcut:` the
    two lists are appended, not ranked together; upgrade if a recall eval shows customer facts crowded out.
  - `purge_facts(S)` (`forget_all`, "forget everything about me"): purges `S` and `P`, as a purge in the default
    conversation purges `P` today.
  - Every other method (events, digests, fitness, artifacts) delegates unchanged.
- No engine call site changes, no new public type, no change to the flow format.
- Known limits, recorded: the conversation keys are this bot's flows' (a key another bot's flow collects, which this
  bot's flows do not, is the customer's here); a flow edit can move a key between the two kinds, and values already
  stored stay where they were written; evolution's fitness counts by `(manifest scope, key)`
  (`evolution/src/fitness.rs:112`, `160`), so a customer fact shown in a conversation earns no exposure there.

**If the owner picks (a) instead** (every fact customer-wide, as drafted): `fact_scope` cuts through `web_owner`, so
`sales/web/u1/c3` → `web/u1`; no K8. Then section 1 must say plainly: a new conversation reuses the old one's order
number, email and every other detail without asking, and the details form is not offered for them.

### 3c. The registry

```sql
CREATE TABLE IF NOT EXISTS conversations (
    owner        TEXT    NOT NULL,  -- '{bot}/web/{sub}'
    conversation TEXT    NOT NULL,  -- 'c' || seq
    seq          INTEGER NOT NULL,  -- 1, 2, ... per owner, never reused
    title        TEXT,              -- the client's, at most 100 characters
    created      INTEGER NOT NULL,  -- unix ms, passed in
    state        TEXT    NOT NULL,  -- 'open' | 'closed'
    closed_at    INTEGER,
    PRIMARY KEY (owner, conversation)
);
```

- **Port** `Conversations` in `core/src/traits.rs`, implemented by `SqliteStore` in new
  `memory-sqlite/src/conversations.rs` (table made in `open()`, `lib.rs:375`): `open(&SessionId, title, now, caps) ->
  Result<Opened, StoreError>`; `list(&SessionId)`; `state(&SessionId, &ConversationId) ->
  Result<Option<ConversationState>, _>`; `close(&SessionId, &ConversationId, now) -> Result<bool, _>`. `Opened` is
  `New(ConversationRecord) | TooManyOpen { cap } | TooMany { cap }`, an outcome. Times passed in.
- **Writers:** only the `/v1/conversations` routes. The resolver reads `state`. Engine, hub and pumps never touch it.
- **Ids (Q2):** `open` counts and inserts under the one connection lock: `seq = MAX(seq) + 1` for the owner, closed
  rows included. No secrecy needed: the session is built from the token's `sub` and requires the owner's row.
- **Title and activity (Q7):** optional, at `open`, trimmed, at most 100 characters, no control characters (newline
  included: `400`); no rename. Last activity per conversation is one key read: `SELECT at FROM events WHERE
  session_id = ? ORDER BY id DESC LIMIT 1`, else `created`. `list` gives the default conversation first (always
  there, `conversation: null`), then the open ones, newest activity first.
- **Closing (Q3):** `state = 'closed'`; the row, log, digest and facts stay; the id is never reused. Waiting inbox rows
  still run, answered into the log; a reply nobody saw is trimmed after 7 days (`TRIM_SESSIONS`). The default
  conversation cannot be closed. Deletion is erasure, in the customers plan (its reads must then include
  `{bot}/web/{sub}/` sessions, the conversation fact scopes and the registry).

### 3d. Attaching to a conversation

`Hello` gains `conversation: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`), and so
does `PostMessage`. **Empty counts as absent** (S9, Q17), as an empty client id (`inbox.rs:165`) and an empty shared
session do. The check is in one resolver:

- New `nsidentity::ConversationResolver { inner, conversations }`. No conversation named: exactly `inner`. Named:
  resolve `inner` with the field cleared; require `Trust::Verified` and a default `web` id; `ConversationId::parse`;
  `state(owner, id) == Some(Open)`; return the identity with `session = owner.in_conversation(id)`.
  `loopback_only()` and `describe()` delegate (M3: tested, K4).
- `Hs256Verifier` and `SharedTokenResolver` refuse a hello naming a conversation (`Denied::NoConversations`), so a
  server without the registry never silently uses the default (hazard 2). The shared login stays as it is (Q12).
- New `Denied::UnknownConversation`, told apart from the flat refusal because the token was genuine (Q6): `POST`
  404, window close 4004, socket one line `{"code":404,"error":"no such conversation"}` then close. Every other
  `Denied` keeps the flat refusal. `Denied`'s doc (`vocabulary.rs:44-50`) says this variant is the one exception
  and comes only after the token was verified.
- In serve the wrapper goes around `ServeAuth` after the store opens (`serve.rs:112-116` makes the auth,
  `:120-123` the store) and is what both binds get (`:261`, `:279`); B3's swaps still apply underneath.

### 3e. List, start, close: HTTP only (Q5)

| Request | Answer |
|---|---|
| `GET /v1/conversations` | `200 {"conversations":[{"conversation":null,"session":"acme/web/u1","title":null,"created":null,"last_activity":…,"state":"open"}, {"conversation":"c2",…}]}` |
| `POST /v1/conversations` body `{"title"?: string}` | `201` the record; `409 {"error":…,"cap":20}` at a cap; `400` a bad title |
| `POST /v1/conversations/{id}/close` | `204`; `404` unknown, closed or the default |

- The handler resolves `Hello { token, session: None, conversation: None }`, requires `Trust::Verified` and a default
  `web` id (else `403`), then `hub.sender_for(bot)` (`channel-hub/src/queues.rs:60`; `None`: `503`, so a removed
  bot whose resolver swap failed gets no new rows). A refused token is a flat `401`.
- The port reaches `channel-http` through `HttpChannel::bind_with(hub, cfg, resolver, platforms, conversations:
  Option<Arc<dyn Conversations>>)`; `bind_on` (`server.rs:128`) passes `None`, so no caller changes. `None`: `404`.
- **Closing releases the session (Q13).** New `Hub::release_session(&SessionId) -> usize` drops its sinks (each
  writer ends, its connection closes) and records the session in the hub's released set, under the sinks lock.
- **Closing races (S4).** A hello resolved just before the close, or a `POST` resolved before it, must not reach the
  closed conversation. So, under the same lock: `attach` of a released session inserts no sink and returns a
  receiver already ended (the window closes at once; its reconnect gets 4004); `take_in` of a released session is
  refused, new `TakeInError::Released`, told as `404` / 4004 / the 404 line. A `POST` whose message was stored and
  whose sink is then released answers `409 {"message_id":…,"error":"the conversation was closed; the message is
  stored and answered into its log"}`, not `503` (Q19). `shortcut:` the set lives as long as the process (a few
  bytes per close); after a restart the registry refuses at the hello. Upgrade if closes ever number in millions.
- A socket-only client (no `[http]`) can attach to a conversation but not start one.

### 3f. Limits

- **Conversations (Q4):** at most 20 open per owner, checked inside `open`'s lock; a total of 10 000 as a sanity
  bound only. Constants in `channel-http`, passed as `ConversationCaps`.
- **Unfinished messages (S5, Q18):** at most 32 per session and 64 per owner, both counted and the row inserted in
  one transaction under the connection lock: new `Inbox::receive_capped(message, now, SessionCaps) ->
  Received::{Stored, Duplicate, SessionFull, OwnerFull}`, called by `take_in` instead of `unfinished` then
  `receive`. This ends D3's count-then-store shortcut (`inbox.rs:182-185`), so both caps hold under concurrency.
  The owner count applies only when `web_owner()` is `Some` (a shared id is client-named, may hold `/`, and keeps
  the session cap alone). New `TakeInError::CustomerBusy`, `429` with its own sentence.
- **The owner count's SQL (S6):** one index range plus an exact filter: `platform = 'session' AND bot = ?b AND
  customer >= ?o AND customer < ?o || '0' AND (customer = ?o OR substr(customer, length(?o) + 1, 1) = '/')`. `/` is
  0x2F, `0` 0x30, so `u1.x`, `u1-x`, `u1x` fall outside; `_` is never a wildcard. K3a asserts the plan line names
  `customer>? AND customer<?`.
- **Running turns (M2, Q15):** one per owner per bot. In `Dispatcher`: before the bot permit, a turn of a session
  with `web_owner()` `Some` takes its owner's permit (one semaphore per owner, made on demand, dropped when idle).
  Order owner, then bot, then shard: nothing holding a bot permit waits for an owner permit, so no cycle. Other
  sessions are untouched. Turns of a customer's other conversations wait in their mailboxes; nothing is refused.

### 3g. The one-process plan's Part D

- **D2 rows:** `customer` is the whole session id, so each conversation is its own inbox conversation. No change.
- **D3 cap:** replaced by `receive_capped` (3f); the per-session 32 and its `Busy` answer are unchanged.
- **D4 retry:** a retried client `message_id` must name the same conversation; the same id in two conversations is
  two messages. The id encoding itself is the separate fix (section 0).
- **D6 missed replies:** read by exact session; attaching to `c2` replays only `c2`'s; a closed one's never.
- **B-steps:** a removed bot's registry rows stay; re-added, its customers' conversations are there again.

### 3h. Telegram topics (Q8)

A private-chat topic as a conversation needs `message_thread_id` read (`telegram.rs:282` reads `chat.id` only), the
session `{bot}/telegram/{chat}/{thread}`, the scope cut extended to `telegram`, the inbox `customer` `{chat}/{thread}`
(else two topics chain as one and one is `Overtaken`, the M5 failure), `ReplyTo` carrying the thread for
`sendMessage` (`:216`), and the general topic as the default. No registry. That is the adapter, the inbox key and the
reply path, none of which this plan touches. **Recommended: a later plan**, after the Telegram manual check.

## 4. Hazards

1. **A wrong scope cut leaks or loses facts.** Only 4-part `web` ids change scope. Tests: every id of
   `fact_scope_drops_the_bot_segment` unchanged; `sales/web/u1/c2` is its own scope (Q14 b) or `web/u1` (a); 5 parts
   stay apart; `local/shared/a/b` unchanged; `sales/…/c3` and `returns/…/c3` never share conversation facts.
2. **Silently in the default conversation.** A hello naming a conversation where no registry is wired is refused.
3. **One customer's turns at once.** With Q15 a customer runs one turn per bot, as today. Across bots, two turns may
   write one customer key; the later wins, as since S4d. With Q14 (b) conversation keys never collide.
4. **One customer takes the bot (M2).** Without Q15: four busy conversations hold all 4 of the bot's
   `serve_worker_slots`, and the 64-message cap keeps them busy for minutes; every other customer of that bot waits.
   No token can do that today. Q15's limit makes it one slot; lowering the open cap does not help, because the
   default conversation always exists (3 open plus the default is already 4).
5. **Closing races (S4).** Tests (K5b): close with a waiting row, it runs and nothing is sent; a hello resolved before
   the close and attached after gets no sink; a `POST` resolved before and taken in after gets `404`; a stored `POST`
   whose sink is released gets `409` with its id.
6. **Id reuse.** Never: closed rows stay and `seq` counts them. Test: open, close, open gives `c2`.
7. **Release and a window's own drop.** A `SinkHandle` dropped after `release_session` finds nothing. Test in hub.
8. **Old clients and stored data.** No field is required; every existing wire test passes unchanged.
9. **The loopback rule (M3).** A wrapper that does not delegate `loopback_only` compiles and passes every other test,
   then lets the shared token bind a public `[http]` address. Tested in K4 and in K6b as serve builds it.
10. **Stale details under (a).** If the owner picks (a), the bot acts on the old conversation's order. Not a bug then,
    a choice; section 1 must say it.

## 5. Steps

Each step one commit, `node scripts/verify.mjs` green, a progress row, the index row the same day.
**Waiting for the one-process plan's C4:** K6a, K6b and K7 (C1b-C4 edit `crates/admin`, `app/src/serve.rs`, the
factory and `connecting-clients.md`; these three steps rebase on C4, not the reverse). K4's `app` lines are test
setup only; if a C-step is open on those files when K4 lands, K4 goes after it. Every other step is library-only.
K3b rebases on the separate message-id fix in `Hub::take_in`.

| Step | Crates | What, and the tests |
|---|---|---|
| K1 | `core`, `identity` | `ConversationId` (with `parse`), `ConversationRecord`, `ConversationState`, `Opened`, `ConversationCaps`, port `Conversations` (no implementor), `SessionId::web`, `web_owner`, `in_conversation`, `customer_scope`, `CUSTOMER_KEY_PREFIXES`; `masked` for 4-part web ids (S3); `nsidentity::session_id` calls `SessionId::web`. Tests: round trip `web` → `in_conversation` → `web_owner`; `in_conversation` `None` on 4-part, shared, cli, try, whatsapp, telegram; `web_owner` `None` for 5 parts and non-web; `parse` refuses `c0`, `c01`, `C1`, `c1/x`, `""`, 20 digits; `sales/web/420777123456/c2` masks as `sales/web/…3456/c2` |
| K2 | `memory-sqlite` (`lib.rs`, new `conversations.rs`) | The table and `impl Conversations`. Tests: `c1`, `c2` per owner, independent across owners and bots; the open cap gives `TooManyOpen` and stores nothing; closed is not listed, `state` says `Closed`; no reuse (hazard 6); `list` order with last activity from one key read; survives a reopen; statements are `SEARCH` |
| K3a | `core`, `memory-sqlite`, `channel-hub` (tests), `channel-http` (tests) | `Inbox::receive_capped`, `SessionCaps`, `Received` (3f). The five doubles gain it, setup only: `channel-http/tests/wire.rs:629`, `:1833`, `channel-hub/src/inbox/tests.rs:103`, `channel-hub/src/missed/tests.rs:51`, `channel-http/src/pump.rs:398`. Tests: both caps refuse and store nothing; the owner count includes the default and its conversations, not `{owner}x`, `{owner}.x`, `{owner}_` nor another bot's; two tasks racing past either cap store exactly the cap; a duplicate id is `Duplicate`; the plan line names `customer>? AND customer<?` |
| K3b | `channel-hub`, `channel-http`, `channel-tcp` | `take_in` through `receive_capped`; `TakeInError::CustomerBusy`, its three ingress arms and sentence. Tests (S1): default, c1, c2 at 32 + 32 + 1 asserts `CustomerBusy`; the 33rd in one session is still `Busy`; a shared session is never counted by prefix |
| K4 | `identity`, setup lines in `channel-http`, `app` | `Hello.conversation`, `ConversationResolver`, `Denied::UnknownConversation`, `Denied::NoConversations`, the `Denied` doc. The 10 `Hello { … }` test literals (section 6) and `messages.rs:57` gain `conversation: None`. Tests (fake port): open resolves to `{bot}/web/{sub}/{c}`; closed, unknown, another bot's (`acme` token naming `billing`'s) and malformed ids are `UnknownConversation`; another owner's `c4` while the token's own owner has no `c4` (so it proves the owner check); `""` is the default (S9); the shared resolver refuses a named one; no conversation is `inner` exactly; **over a loopback-only inner the wrapper is loopback-only with the same `describe()`, and over a verifying one it is not (M3)** |
| K5a | `channel-http`, `channel-tcp` | Window and socket hellos and the `POST` body carry `conversation`; `UnknownConversation` answered apart. Tests, both crates: two conversations of one token are two sessions with their own replies; a reply in one reaches no window of the other; unknown gets its own refusal, a bad token the flat one; a retried `message_id` is per conversation |
| K5b | `channel-hub`, `channel-http` | `Hub::release_session` and the released set; `TakeInError::Released`; `bind_with`; the three routes, the caps, title rules, the `sender_for` check, the released-`POST` `409`. Tests: list, start, close, list; `401` no token, `403` shared token, `404` no registry, `503` no queue; `409` at the cap; `400` a title with a newline; a window on a closed conversation is closed and its reconnect gets 4004; hazards 5 and 7 |
| K8 | `engine` | `ConversationFacts` around the store in `Engine::new` (Q14 b; dropped if a). Tests with a two-flow set and the testkit store: in c2 the flow asks for `order.number` given in c1 and offers its form, but not `customer.email`; c1 keeps its `order.number` after c2 stores another; a default conversation's `order.number` is not in c3; a key no flow names, told in c1, is shown in c2; a handoff `forget` in c2 leaves c1's value; `forget_all` in c2 purges both scopes; the default conversation's reads and writes are byte-for-byte today's |
| K9 | `engine` (`dispatch.rs`) | The per-owner turn permit (Q15). Tests: two conversations of one customer with 4 slots run one turn at a time; a second customer's turn runs beside them; a shared or WhatsApp session is not limited; the existing dispatch tests pass unchanged |
| K6a | `settings` (`bots.rs`), `app` (`factory.rs` tests) | `fact_scope` for a 4-part web id (Q14). Tests through `scope_mapping(true)` (S8): `sales/web/u1/c2` maps as 3b says, the default and `returns/web/u1` keep `web/u1`; with the real store, the S4d sharing test's twin for conversations. After C4 |
| K6b | `app` (`serve.rs`) | The wrapper around `ServeAuth` after the store opens; `bind_with` with the store. Tests: **`shared_auth_on_a_public_http_address_is_refused_at_bind_with_no_web_bot` rerun with the wrapped resolver built as serve builds it (M3)**; e2e: the registry survives a restart; a conversation message stored before a crash is answered after it, in its own conversation. After C4 |
| K7 | docs, examples | `connecting-clients.md` (routes, hello field, 4004, 409, caps, which facts carry over); `crates/channel-http/examples/web-chat.html` picker (list, new, switch, close; titles via `textContent`); `desktop-client.py --conversation`; the index. After C4 |

Order: K1 first. Then K2, K3a, K4, K8 and K9 in parallel (K3a and K4 both add test setup in `channel-http`: land one
before the other's rebase). K3b after K3a. K5a after K4 and K3b. K5b after K2 and K5a. After C4: K6a (after K1 and
K8), K6b (after K5b), K7 last. About 60 new tests.

## 6. New public items, dependencies, test changes

- **New public items** (Q10): `ns-core`: `ConversationId`, `ConversationRecord`, `ConversationState`, `Opened`,
  `ConversationCaps`, trait `Conversations`, `SessionId::web`, `web_owner`, `in_conversation`,
  `conversation::customer_scope`, `CUSTOMER_KEY_PREFIXES`, `Inbox::receive_capped`, `SessionCaps`, `Received`.
  `ns-identity`: `Hello.conversation`, `ConversationResolver`, `Denied::UnknownConversation`,
  `Denied::NoConversations`. `ns-channel-hub`: `Hub::release_session`, `TakeInError::CustomerBusy`,
  `TakeInError::Released`. `ns-channel-http`: `HttpChannel::bind_with`, `CONVERSATIONS_PATH`. The engine's
  `ConversationFacts` and owner permits are crate-private. `ConversationRecord` avoids the name of
  `nschannel_http::Conversation` (`platform.rs:72`).
- **New dependencies:** none.
- **Existing test assertions that change: none.** Setup lines that change (owner to confirm they are setup only): the
  `Hello { … }` literals at `identity/src/resolvers.rs:108`, `127`, `139`, `153`, `168`, `app/src/serve/auth.rs:162`,
  `176`, `app/src/factory.rs:1486`, `1527`, `app/src/serve/runtimes/tests.rs:47`; the five `impl Inbox` doubles
  (K3a). `app/tests/e2e.rs:198-204` and `339-345` keep their copies of the old cut, right for the ids they use. If
  any assertion turns out to need a change, the step stops and asks.

## 7. Questions for the owner

None answered yet. Q4, Q7, Q10, Q12 and Q13 are updated by the review; Q14-Q19 are new.

- **Q1. Where the session-id shape lives.** **Recommended: `ns-core`, as methods on `SessionId`**, `nsidentity`
  delegating. Alternative: keep it in `ns-identity` and add it as a dependency of `ns-channel-hub`.
- **Q2. How ids are minted.** **Recommended: `c1`, `c2`, … per customer and bot, never reused**, ownership checked.
  Alternative: 128 random bits, adding `getrandom` to `memory-sqlite`, for no gain in access control.
- **Q3. Close, not delete.** **Recommended: close keeps log, facts and row; deletion is erasure, in the customers
  plan.** Alternative: a `DELETE` removing the conversation's events, FTS rows, digest, facts and inbox rows now.
- **Q4. The numbers (S7).** **Recommended: 20 open conversations per customer per bot; closed ones do not count; a
  total of 10 000 as a sanity bound; 64 unfinished messages per customer.** The draft's "200 in all" would lock out
  for good a customer who opens one conversation per issue, since closed rows are never deleted. Alternative: cap
  the total too and allow deleting closed rows past N.
- **Q5. Where list, start and close are.** **Recommended: HTTP only; hellos only attach.** Alternative:
  `"conversation":"new"` in a hello, which needs a new frame on both wires to tell the minted id.
- **Q6. Refusing an unknown or closed conversation.** **Recommended: its own answer (404, close 4004, one socket
  line)**, only after the token was verified. Alternative: the flat refusal, so a client cannot tell a dead
  conversation from a dead token.
- **Q7. Titles.** **Recommended: optional, set at start, at most 100 characters, no control characters or newlines,
  no rename; last activity read from the log.** Alternative: a rename route, or a title the server writes.
- **Q8. Telegram topics.** **Recommended: a later plan** (3h). Alternative: a K10 here.
- **Q9. Recall of earlier conversations** ("what we talked about in c1"). Serve writes digests under `global`.
  **Recommended: a later plan** passing `scope_for` to `write_session_digests`. Alternative: one step here.
- **Q10. The public items** of section 6 (now with `receive_capped`, `customer_scope`, `Released`). **Recommended:
  yes.**
- **Q11. Conversations are per bot.** `sales`'s list does not show `returns`'s. **Recommended: yes.**
- **Q12. The shared-token login and conversations.** **Recommended: a hello naming a conversation is refused** under
  the shared token. Consequence: conversations cannot be tried on a loopback development setup with the shared
  login, the K7 picker included; trying them needs a JWT (`ns-app token`). Alternative: ignore the field there.
- **Q13. Closing ends the windows on it**, and a hello or `POST` racing the close is refused (3e). **Recommended:
  yes.** Alternative: windows keep talking until they disconnect; the check is at the next hello only.
- **Q14. Which facts carry over to a new conversation (M1).** **Recommended (b): the customer's facts carry over;
  the details a flow collects stay in their conversation** (3b), through an engine-private wrapper, no format change.
  *Example of (b):* Jana asked about order 1001 in conversation 1. A week later she opens conversation 2: "I want to
  return something." The bot greets her by name, knows her email, and asks "Which order is it?"; back in
  conversation 1, order 1001 is still the one being discussed. Alternative **(a), as drafted: every fact carries
  over**, no engine step. *Example of (a):* in conversation 2 the bot already has order 1001 filled and starts the
  return for it without asking; if she meant order 1002 she has to notice and correct it. (The review's own option,
  keying on the flows' `write_scope`, cannot work: section 0.)
- **Q15. One running turn per customer per bot (M2).** **Recommended: yes**, a permit per customer in the dispatcher
  (K9), so a customer holds at most one of the bot's 4 `serve_worker_slots` as today, and their other conversations
  wait their turn. Alternative: no limit, accepting that one customer with four busy conversations stalls everyone
  else on that bot for minutes (a lower open cap does not help: the default conversation always exists).
- **Q16. What counts as "about the customer" among a flow's details.** **Recommended: keys starting `customer.` or
  `user.`, as a constant in core** with a `shortcut:` comment (upgrade to a `[memory]` key when a company names
  them otherwise). Alternative: a `[memory] customer_keys` setting now.
- **Q17. `"conversation": ""`.** **Recommended: the same as leaving it out** (the default conversation), as every
  other optional field. Alternative: refuse it as an unknown conversation.
- **Q18. Both message caps in one store call (S5).** **Recommended: `Inbox::receive_capped`, counting and inserting
  in one transaction**; it replaces D3's count-then-store shortcut, so 32 and 64 hold under concurrent requests.
  Alternative: keep count-then-store and state the real bound (up to `max_connections` over the cap).
- **Q19. A `POST` stored just before its conversation was closed.** **Recommended: `409` with the stored
  `message_id`** and a sentence that it will be answered into the log. Alternative: today's `503`, which tells the
  client to retry a message already stored.

## 8. Not verified

- No build or test was run; sizes and "about 60 tests" are estimates.
- Telegram's private-chat topics: from the owner's note, not the Bot API documentation.
- SQLite's actual plans for the owner count and the registry statements (K2, K3a decide).
- That a released window's close without a close frame (`chat.rs:288-291`) makes the example page reconnect and
  show 4004 as intended; K5b's test decides whether a 4004 frame is needed on release.
- That appending the two search lists in `ConversationFacts` (3b) keeps recall quality; no recall eval was run.
- Whether any `[[bots]]` entry overrides `serve_worker_slots`; Q15's limit does not depend on it.
- C1b-C4's final edits to `serve.rs`, the factory and the docs; K6a, K6b and K7 are re-read against them.
- The customers draft beyond `2026-12-08-customers-draft.md:150-160` and `380-395`.

## Progress

| Step | State | Commit | Notes |
|---|---|---|---|
| Plan | drafted 9 Dec | `8090206` | |
| Independent review | done 9 Dec | `071aa71` | Approve with changes: M1-M3, S1-S9, notes (`2026-12-09-conversations-review.md`) |
| Revised to the review | done 9 Dec | | Every finding taken in (section 0); M1 answered by fact key, not `write_scope`; K8, K9 added. Waits for Q1-Q19 |
| Go-ahead | 9 Dec | `ab7ab6b` | The owner said "continue" without answering Q1-Q19: every step is built on the recommendations. Q14 as (b): facts whose key starts `customer.` or `user.` carry over between a customer's conversations; what a flow collects stays in its conversation |
| K1 | done 9 Dec | `09a9c2c` | `ConversationId`, the `Conversations` port, the web session id helpers in `ns-core` |
| K2 | done 9 Dec | `b662a8b` | The `conversations` table and its registry |
| K8 | done 9 Dec | `c8d4c4a` | Facts about the customer carry over; a flow's details stay in their conversation |
| K3a | done 9 Dec | `cd676bb` | `Inbox::receive_capped`: both caps counted and the row stored in one transaction |
| K9 | done 9 Dec | `ef492ba` | One running turn per web customer per bot |
| K6a | done 9 Dec | `203cf9f` | A conversation's own fact scope is `web/{sub}/{bot}/{c}` (not the plan's text); every existing scope unchanged |
| K3b | done 9 Dec | `9300e15` | `take_in` stores through `receive_capped`; a customer's 65th unanswered message is refused |
| K4 | done 9 Dec | `a09b0c8` | `Hello.conversation` and the `ConversationResolver` checking it against the registry |
| K5a | done 9 Dec | `9a5224f` | The window, the socket and `POST /v1/messages` name a conversation; an unknown one is answered apart |
| K5b | done 9 Dec | `e478b35` | `/v1/conversations` (list, start, close); a closed conversation releases its session |
| K6b | done 9 Dec | `f2be479` | Serve wraps its resolver with the registry and binds `[http]` with the store |
| K7 | done 9 Dec | `8f18013` | `docs/connecting-clients.md` and both example clients describe conversations. Not run against a live serve; its manual check is below |
| Known | 9 Dec | | `nscore::customer_scope` no longer matches the scope shape and nothing calls it: removed 9 Dec (F7 of `2026-12-09-day-review.md`). The retry path of `POST /v1/messages` does not check that the stored row belongs to the caller's session (the id encoding makes a collision impossible; the check needs a port change). Telegram private-chat topics are not handled (Q8) |

**The manual check K7 left** (from its step report, not in git; not run yet):

1. Connect: the bar shows "First conversation".
2. Type a title and press "new": it is listed as `title (c1)` and the state reads "connected to c1".
3. Send a message: the reply arrives. Switch to the first conversation: c1's reply is not shown.
4. Start a 21st open conversation: the `409` text appears as a note.
5. A title with a newline cannot be typed in the box; send one with curl and check for `400`.
6. Close c1 from a second tab while the first tab is on it: the first tab reconnects, gets 4004, and goes back to the first conversation.
7. Paste the shared token: the bar stays hidden with the 403 note.
8. A title like `<b>x</b>` shows literally.
