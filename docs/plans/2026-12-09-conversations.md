# Conversations owned by the customer: several threads with one bot, facts shared

Drafted 9 Dec 2026 on branch `one-process` (at `b4ceb6d`, D5 and D6 still landing in the working tree and in
`../ns_wt2`), from the owner's two decisions of 9 Dec: "make conversations owned by the customer" and "I want facts
carried over". Not reviewed, not approved. When adopted it becomes `docs/plans/2026-12-09-conversations.md` with a
row in `docs/plans/README.md`. Read only; no build or test was run for it.

## 1. What the owner gets

- A verified web customer can have several conversations with one bot. Each has its own log, order, rolling summary,
  flow position, inbox rows and missed replies. What the bot knows about the customer (facts) is one set, shared by
  every conversation of that customer and, as since S4d, by every bot.
- The server mints each conversation's id and keeps a list of who owns which. A client proves who it is with its
  token and names a conversation; it can only ever reach its own. A token for bot A cannot reach bot B's.
- A client can list its conversations, start one, close one (`/v1/conversations`), and attach to one: the window's
  hello, the socket's hello and `POST /v1/messages` take an optional `conversation`. Left out, it is the conversation
  the customer has today, so existing clients and stored data work unchanged and nothing migrates.
- Bounds: at most 20 open conversations per customer per bot (Q4), and at most 64 unfinished messages per customer
  beside the 32 per conversation the one-process plan set (S11, Q22).
- Unchanged: WhatsApp (one conversation per number), Telegram (one per chat; topics are a later plan, Q8), the
  shared-token login `{bot}/shared/{session}`, the terminal, the test chat.

## 2. Where things stand (read 9 Dec at `b4ceb6d`)

**Identity.** `nsidentity::session_id(bot, sub)` builds `{bot}/web/{sub}` (`identity/src/vocabulary.rs:116-118`) and
is the only builder of a `web` id outside tests; its doc calls it "the one place that knows how a verified session id
is shaped". `valid_claim` (`:122-127`) allows `[A-Za-z0-9_.:-]{1,64}`, no `/`; the verifier checks `bot` and `sub`
with it (`jwt.rs:150`) and so does minting (`issue.rs:57`). So no stored `web` id has more than three parts.
`Hello { token, session }` (`vocabulary.rs:104-109`) does not deny unknown fields. `Hs256Verifier` ignores `session`
(`resolvers.rs:14-23`, pinned by `the_jwt_resolver_ignores_a_client_chosen_session`, `:125-133`);
`SharedTokenResolver` makes `{bot}/shared/{whatever the client named}` with no charset check, `/` included
(`:60-75`). `Identity { bot, session, trust }` (`:11-18`) has no subject field.

**Ways in.** Window: parse `Hello` (`channel-http/src/chat.rs:97`), resolve (`:108`), attach (`:119`), `take_in`
(`:193`). Socket: the same at `channel-tcp/src/listener.rs:280`, `292`, `301`, `355`; a refused hello closes with
nothing sent. `POST /v1/messages`: `Hello` built from the bearer and `body.session` (`messages.rs:57-60`), resolve
(`:61`), attach (`:78`), `take_in` (`:84`). `PostMessage` is in `wire.rs:212-224`. Routes: `server.rs:292-316`
(`OPTIONS` already allows `GET`). Window close code 4001 means "hello not accepted" (`ws.rs:190-192`), and the
example page reacts to it (`examples/web-chat.html:239-243`); its hello is `{token}` only (`:220`). Reply frames carry
the full session id (`wire.rs:71-85`), so a client already sees which conversation a reply belongs to.

**Hub.** Sinks and per-session holders are keyed by `SessionId` (`channel-hub/src/hub.rs:28`, `outbound.rs:100`);
nothing parses the id. `take_in` (`inbox.rs:142-212`) mints `{session}:h:…` or `{session}:c:{client}` ids, so a
retry is per conversation, and caps a session at `UNFINISHED_CAP = 32` (`:43`, `:186`) through
`Inbox::unfinished(platform, bot, customer)` (`core/src/traits.rs:842-847`). `channel-hub` depends on `ns-core`
only.

**Store.** One SQLite file. Events keyed `(session_id, id)` (`memory-sqlite/src/lib.rs:384-393`); `sessions()`
lists every session id (`:1820-1838`). Facts are keyed by a scope string. The inbox stores session rows under
platform `session` with `customer` = the whole session id, and chains, caps and lists undelivered replies by
`(platform, bot, customer)` (`inbox.rs:69-89`, `UNDELIVERED` `:176-180`, `UNFINISHED` `:184-186`); index
`inbox_conversation (platform, bot, customer, id)`. The connection is one `tokio::sync::Mutex` (`lib.rs:8`, `13`).

**Engine.** Mailboxes, flow state (`active_flow` from the log, `turn/run.rs:1511-1520`), summaries and pending
confirmations live in the session's log. Facts are read by `scope_for(session)` (`run.rs:43`, `memory.rs:128`), and a
flow's filled details are the scope's fact keys (`run.rs:1403-1405`). Recall of "an earlier conversation" reads
digests by scope (`retrieval.rs:66-108`), but serve writes digests under `global` (`settings/src/config.rs:1873-1879`,
a `shortcut:`), so serve has no cross-conversation recall today.

**The scope cut.** `factory::fact_scope` drops the first segment: `sales/web/u1` → `web/u1`
(`app/src/factory.rs:1163-1171`, used by `scope_mapping` `:1150-1161` and by the test chat's `scope_of`,
`admin/try_chat.rs:329-331`, whose sessions are `{bot}/try/{chat}`, `:323-325`). Its test pins
`local/shared/a/b` → `shared/a/b` (`factory.rs:2160`), so the cut must not touch shared ids.
`app/tests/e2e.rs:198-204` keeps its own copy of the old cut.

**Everything else that reads a session id**, each fine with a 4-part `web` id: `SessionId::masked` hides only a last
segment that is a phone number or a business-scoped id (`core/src/event.rs:15-31`); the evolution pass filters by
`{bot}/` prefix (`evolution/src/pass.rs:765-770`, `settings/src/bots.rs:232`, `323`); `write_session_digests` walks
every session (`evolution/src/consolidate.rs:53-84`); WhatsApp and Telegram build `{bot}/whatsapp/{id}` and
`{bot}/telegram/{chat}` (`whatsapp.rs:209`, `telegram.rs:297-301`); the terminal `{bot}/cli/{session}`
(`app/src/cli.rs:138-140`). `ns-app token` (`main.rs:131`, `cli.rs:547`) mints `{bot, sub}`; a token names no
conversation and does not change.

**Telegram topics.** The adapter reads `message.chat.id` only and sends `{chat_id, text}` (`telegram.rs:216`,
`282-295`); `message_thread_id` is not read.

## 3. Design

### 3a. Three ids, one session id

The customer is `(bot, sub)` from the token. The conversation is a server-minted id. The channel (`Via`) stays a
column of the inbox row and never splits a conversation (the one-process plan's M5 rule).

- Session id of conversation `c3`: `{bot}/web/{sub}/c3`. The default conversation keeps `{bot}/web/{sub}`.
  Unambiguous: neither `sub` nor a conversation id can hold `/`.
- The shape moves to `ns-core`, beside `SessionId`, because the hub, `memory-sqlite` and `app` all need to cut it and
  `ns-core` is the one crate all three already depend on (Q1). New in `core/src/conversation.rs`:
  `SessionId::web(bot, sub)`; `SessionId::web_owner(&self) -> Option<&str>`, which is `Some("{bot}/web/{sub}")` for a
  3-part or 4-part `web` id and `None` for any other (shared, cli, try, whatsapp, telegram, 5 parts);
  `SessionId::in_conversation(&self, &ConversationId) -> Option<SessionId>`, `Some` only on a 3-part `web` id.
  `nsidentity::session_id` keeps its signature and calls `SessionId::web`.
- **The owner key** is the customer's default session id, `{bot}/web/{sub}`. It holds the bot, so every registry
  lookup is per bot by construction.

### 3b. Facts carried over

`fact_scope(sid)` becomes: take `sid.web_owner()` when `Some`, else the whole id; then drop the first segment.

- `sales/web/u1/c3` → `web/u1`, the scope every fact of that customer is already stored under. **Nothing to migrate:**
  the default conversation's scope string is unchanged, and so are the shared, cli, try, whatsapp and telegram ones
  (all `None` from `web_owner`). Every assertion of `fact_scope_drops_the_bot_segment` and
  `serve_scopes_facts_by_customer_and_the_terminal_by_global` (`factory.rs:2156-2176`) holds as it is.
- What this means in a flow: a detail filled in one conversation counts as filled in the others (the flow's offer is
  the scope's fact keys). That is "facts carried over"; which flow is on, and where, stays per conversation.

### 3c. The registry

A table in `ns.sqlite`, created at open like the inbox:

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

- **Port** in `core/src/traits.rs`, `Conversations`, implemented by `SqliteStore` in a new
  `memory-sqlite/src/conversations.rs`:
  `open(owner, title, now, caps) -> Result<Opened, StoreError>`; `list(owner) -> Result<Vec<ConversationRecord>, _>`;
  `state(owner, id) -> Result<Option<ConversationState>, _>`; `close(owner, id, now) -> Result<bool, _>`.
  `Opened` is `New(ConversationRecord) | TooManyOpen { cap } | TooMany { cap }`: an outcome, not an error.
  Times are passed in; the store reads no clock (as `Inbox`).
- **Who writes it:** only the `/v1/conversations` routes (3e). The resolver reads it (`state`). The engine, the hub and
  the pumps never touch it.
- **Ids are minted without randomness (Q2).** `open` counts and inserts under the one connection lock, so it is
  atomic: next `seq` = `MAX(seq) + 1` for the owner, closed rows included, id `c{seq}`. An id needs no secrecy: the
  server builds the session from the token's `sub` and requires the owner's row, so knowing `c4` gives nothing.
  Per-owner numbers also say nothing about other customers. So `getrandom` stays in `ns-admin` only.
- **Title and last activity.** The title is the client's, optional, at `open`; no rename and no server-made title in
  this plan (Q7). Last activity is read, not written: `MAX(at)` of the session's events by the events key, else
  `created`. `list` returns the default conversation first (it always exists, `conversation: null`), then the open
  ones, newest activity first.
- **Closing (Q3).** `close` sets `state = 'closed'`; the row stays, so an id is never reused. The log, its digest and
  facts stay; the conversation can no longer be attached or written to and leaves the list. Its waiting inbox rows
  still run (answered into the log); a reply nobody saw stays undelivered and is trimmed after 7 days with the other
  session rows (`TRIM_SESSIONS`). The default conversation cannot be closed. Deleting a conversation with its log is
  erasure, which belongs to the customers plan (its C-steps must then also read `{bot}/web/{sub}/` sessions and the
  registry; its key-range read, `customers-draft.md:388`, needs the `/`..`0` bound below to include them).

### 3d. Attaching to a conversation

`Hello` gains `conversation: Option<String>` (`#[serde(default, skip_serializing_if = "Option::is_none")]`), and
`PostMessage` gains the same field. The check sits in one place, a resolver:

- New `nsidentity::ConversationResolver { inner: Arc<dyn IdentityResolver<Hello>>, conversations: Arc<dyn
  Conversations> }`. With no conversation named it is `inner`, unchanged. With one: resolve `inner` with the field
  cleared; require `Trust::Verified` and `web_owner() == session` (a default web id); require the id to pass
  `valid_claim`; require `state(owner, id) == Some(Open)`; then return the identity with `session =
  owner.in_conversation(id)`. `loopback_only()` and `describe()` delegate.
- `Hs256Verifier` and `SharedTokenResolver` refuse a hello that names a conversation (`Denied::NoConversations`),
  so a server without the registry never silently puts a client in the default conversation (hazard 2). The shared
  login stays as it is (Q12).
- New `Denied::UnknownConversation`. The ingresses answer it apart from the flat refusal, because the token was
  genuine and the client must learn to drop the id, not refresh the token (Q6): `POST` 404, window close code 4004,
  socket one line `{"code":404,"error":"no such conversation"}` then close. Every other `Denied` keeps today's flat
  refusal.
- In serve, the wrapper goes around `ServeAuth` after the store opens (`serve.rs:112-116` makes the auth before the
  store, `:120`), so B3's swaps still apply underneath and the bind-time loopback check is unchanged.

### 3e. List, start, close: HTTP only

On `[http]`, with the bearer token (Q5):

| Request | Answer |
|---|---|
| `GET /v1/conversations` | `200 {"conversations":[{"conversation":null,"session":"acme/web/u1","title":null,"created":null,"last_activity":…,"state":"open"}, {"conversation":"c2",…}]}` |
| `POST /v1/conversations` body `{"title"?: string}` | `201` the new record; `409 {"error":…,"cap":20}` at a cap; `400` title over 100 characters |
| `POST /v1/conversations/{id}/close` | `204`; `404` unknown, closed or the default |

- The handler resolves `Hello { token, session: None, conversation: None }`, requires `Trust::Verified` and a default
  `web` id (else `403`: the shared login has no conversations), and calls the port with that id as owner. A token
  refused is a flat `401`, as today.
- The port reaches `channel-http` through a new `HttpChannel::bind_with(hub, cfg, resolver, platforms,
  conversations: Option<Arc<dyn Conversations>>)`; `bind_on` stays and passes `None`, so none of its callers
  changes. With `None` the three routes are `404`.
- A close also ends the windows and sockets holding that session: new `Hub::release_session(&SessionId) -> usize`
  drops its sinks, so each writer ends and its connection closes (Q13). A reconnect is refused with 4004.
- A socket-only client (no `[http]`) can attach to a conversation but not start one (Q5).

### 3f. Limits

- **Conversations:** at most 20 open and 200 in all per owner (Q4), enforced inside `open`'s lock. Constants in
  `channel-http`, passed in as `ConversationCaps`, so the store holds no policy.
- **Unfinished messages per customer:** at most 64 across the default and every conversation of one owner, checked in
  `take_in` after the per-session 32. New port method `Inbox::unfinished_under(platform, bot, owner)`: rows where
  `customer = owner` or `customer >= owner || '/' AND customer < owner || '0'` (`/` is 0x2F, `0` is 0x30), so the
  `inbox_conversation` index serves it as a range and `_` in a `sub` is never a wildcard. Applied only when
  `web_owner()` is `Some`; a shared id is client-named and may hold `/`, so it keeps the per-session cap alone. New
  `TakeInError::CustomerBusy`, told as 429 with its own sentence. Same count-then-store shortcut as D3's cap.

### 3g. The one-process plan's Part D

- **D2 session rows:** `customer` is the whole session id, so each conversation is its own inbox conversation. No
  change.
- **D3 `take_in` and the cap:** 32 per conversation unchanged; the per-customer 64 is added (3f).
- **D4 retry:** a client `message_id` is stored as `{session}:c:{id}`, so a retry must name the same conversation; the
  same id in two conversations is two messages, as for two customers. No change.
- **D6 missed replies:** `undelivered(session, bot, session id)` is per conversation; attaching to `c2` replays only
  `c2`'s. A closed conversation's are never replayed (3c).
- **B-steps:** a removed bot's registry rows stay; re-added, its customers' conversations are there again.

### 3h. Telegram topics (Q8)

Mapping a private-chat topic onto a conversation would take: reading `message_thread_id` (and the "is a topic"
flag) in the update; the session `{bot}/telegram/{chat}/{thread}`; the scope cut extended to `telegram` so facts
stay per chat; the inbox `customer` becoming `{chat}/{thread}`, or rows of two topics chain as one conversation and
one is given up as `Overtaken` (the M5 failure); `ReplyTo` carrying the thread so `sendMessage` gets
`message_thread_id`; the general topic as the default conversation. No registry: Telegram mints and owns the topic
ids. That is the platform adapter, the inbox key and the reply path, none of which this plan touches, and the
Telegram plan's manual check is still open. **Recommended: a later plan**, after that check.

## 4. Hazards

1. **A wrong scope cut leaks or loses facts.** The cut is only for `web` ids of 3 or 4 parts. Tests: every id kind
   of `fact_scope_drops_the_bot_segment` unchanged; `sales/web/u1/c2` → `web/u1`; `x/web/u1/c2/d` (5 parts) is its
   own scope; `local/shared/a/b` unchanged.
2. **Silently in the default conversation.** A hello naming a conversation where no registry is wired is refused,
   never treated as the default (3d). Test in `identity`.
3. **One customer's turns at once.** Several conversations of one customer can run turns in parallel (today only
   across bots). Two of them writing the same fact key: the later write wins, as across bots since S4d; a flow in one
   conversation may find a detail changed by another. Recorded, not changed.
4. **One customer holds more turn slots.** Today one customer is one session per bot, so one running turn. With 20
   open conversations they can hold up to 20 of the shard's slots (`ShardSlots`, `engine/src/dispatch.rs:118`).
   Bounded by the open cap; a per-customer running-turn limit is not in this plan (Q4).
5. **Messages to a conversation being closed.** A message stored before the close runs and is answered into the log;
   one sent after the release is refused at the next hello. Test: close with a waiting row; it runs, nothing is sent.
6. **Id reuse.** Never: closed rows stay and `seq` counts them. Test: open, close, open gives `c2`.
7. **Release and a window's own drop.** `release_session` removes the session's sinks; a `SinkHandle` dropped later
   must find nothing and do nothing. Test in `channel-hub`.
8. **Old clients and stored data.** No hello, body or frame field is required; every existing test of the wire,
   which never sends `conversation`, must pass unchanged.

## 5. Steps

After D5 and D6 land (they edit `chat.rs`, `listener.rs` and `serve.rs`). Each step one commit, `node
scripts/verify.mjs` green, a progress row, the index row the same day.

| Step | Crates | What, and the tests |
|---|---|---|
| K1 | `core`, `identity` | `ConversationId`, `ConversationRecord`, `ConversationState`, `Opened`, `ConversationCaps`, the `Conversations` port (no implementor yet), `SessionId::web`, `web_owner`, `in_conversation`; `nsidentity::session_id` calls `SessionId::web`. Tests: `web` then `in_conversation` round-trips to `web_owner`; `in_conversation` is `None` on a 4-part, shared, cli, try, whatsapp or telegram id; `web_owner` is `None` for 5 parts and for every non-web kind |
| K2 | `memory-sqlite` | The `conversations` table and `impl Conversations for SqliteStore`. Tests: ids `c1`, `c2` per owner and independent across owners and bots; the open cap and the total cap give `TooManyOpen`/`TooMany` and store nothing; closed is not listed and `state` says `Closed`; no reuse after a close (hazard 6); `list` puts the default first, then by last activity read from events; the table survives a reopen; the statements are `SEARCH`, not `SCAN` (query plan) |
| K3a | `core`, `memory-sqlite`, `channel-hub` (test), `channel-http` (tests) | `Inbox::unfinished_under`. The four test doubles (`channel-http/tests/wire.rs:629`, `:1828`, `channel-hub/src/inbox/tests.rs:103`, `channel-http/src/pump.rs:398`) gain the method; no assertion changes. Tests: counts the default and its conversations, not `{owner}x` nor `{owner}_` lookalikes, not another bot's; the query is a `SEARCH` |
| K3b | `channel-hub`, `channel-http`, `channel-tcp` | The per-customer cap in `take_in`, `TakeInError::CustomerBusy` and its three ingress arms and wire sentence; `Hub::release_session`. Tests: the 65th unfinished message over two conversations is refused and nothing is stored, the per-session 32 still applies first; a shared session is not counted by prefix; hazard 7 |
| K4 | `identity`, setup lines in `channel-http`, `app` | `Hello.conversation`, `ConversationResolver`, `Denied::UnknownConversation`, `Denied::NoConversations`. The 11 `Hello { … }` literals gain `conversation: None` (section 6). Tests (with a fake port): an open conversation resolves to `{bot}/web/{sub}/{c}`; closed, unknown, another owner's, another bot's (`acme` token naming `billing`'s), a `/` or 65 characters each `UnknownConversation`; a shared token naming one is refused; no conversation is `inner` exactly; hazard 2 |
| K5a | `channel-http`, `channel-tcp` | Attach: window and socket hellos and the `POST` body carry `conversation`; `UnknownConversation` answered apart (404, 4004, one line). Tests, both crates: two conversations of one token are two sessions with their own replies; a reply in one reaches no window of the other; unknown gets its own refusal and a bad token still the flat one; a retried `message_id` is per conversation |
| K5b | `channel-http` | `bind_with`, the three `/v1/conversations` routes, the caps, the close releasing the session. Tests: list, start, close, list again; `401` with no token, `403` under the shared token, `404` with no registry; `409` at the cap; a window on a closed conversation is closed and its reconnect gets 4004 |
| K6a | `app` (`factory.rs`) | `fact_scope` through `web_owner`. New test: `sales/web/u1/c2` and `returns/web/u1` read one fact set; 5 parts stay apart. May run any time after K1 |
| K6b | `app` (`serve.rs`) | The wrapper around `ServeAuth` after the store opens, `bind_with` with the store. Tests (e2e, with the real store): a fact told in `c1` is used in `c2` and in the default; the registry survives a restart; a conversation message stored before a crash is answered after it, in its own conversation |
| K7 | docs, examples | `connecting-clients.md` (conversations, the routes, the hello field, 4004, the caps, the scope); `web-chat.html` gains a picker (list, new, switch, close); `desktop-client.py --conversation`; the plans index |

Order and parallel work: K1 first. Then K2, K3a, K4 and K6a in parallel (K2 and K3a touch different files of
`memory-sqlite`; K3a and K4 both add test setup in `channel-http`, so land one before the other's rebase). K3b after
K3a. K5a after K4 and K3b. K5b after K2 and K5a. K6b after K5b. K7 last. About 45 new tests.

## 6. New public items, dependencies, test changes

- **New public items** (Q10): in `ns-core`: `ConversationId`, `ConversationRecord`, `ConversationState`, `Opened`,
  `ConversationCaps`, trait `Conversations`, `SessionId::web`, `SessionId::web_owner`, `SessionId::in_conversation`,
  `Inbox::unfinished_under`. In `ns-identity`: `Hello.conversation`, `ConversationResolver`,
  `Denied::UnknownConversation`, `Denied::NoConversations`. In `ns-channel-hub`: `Hub::release_session`,
  `TakeInError::CustomerBusy`. In `ns-channel-http`: `HttpChannel::bind_with`, the path constant
  `CONVERSATIONS_PATH`. `ConversationRecord` avoids the name of `nschannel_http::Conversation` (`platform.rs:72`, a
  platform return address).
- **New dependencies:** none. No crate gains a workspace or third-party dependency.
- **Existing test assertions that change: none.** Setup lines that change (owner to confirm they are setup only):
  the `Hello { … }` literals at `identity/src/resolvers.rs:108`, `127`, `139`, `153`, `168`,
  `app/src/serve/auth.rs:162`, `176`, `app/src/factory.rs:1492`, `1533`, `app/src/serve/runtimes/tests.rs:47` (and
  the one production literal, `channel-http/src/messages.rs:57`); the four `impl Inbox` test doubles in K3a.
  `app/tests/e2e.rs:198-204` keeps its own copy of the old cut, which is right for the ids it uses; the new e2e tests
  use `SessionId::web_owner`. If any assertion turns out to need a change, the step stops and asks.

## 7. Questions for the owner

- **Q1. Where the session-id shape lives.** **Recommended: `ns-core`, as methods on `SessionId`** (3a), with
  `nsidentity::session_id` delegating: one place, no new dependency. Alternative: keep it in `ns-identity` and add
  `ns-identity` as a dependency of `ns-channel-hub` (for the per-customer cap), leaving `memory-sqlite` unaware.
- **Q2. How ids are minted.** **Recommended: `c1`, `c2`, … per customer and bot, never reused**, no randomness;
  ownership is checked, not hidden. Alternative: 128 random bits per id, which adds `getrandom` to `memory-sqlite`
  and makes ids long, for no gain in access control.
- **Q3. Close, not delete.** **Recommended: close keeps the log, facts and registry row; deletion is erasure, in the
  customers plan.** Alternative: a `DELETE` that also removes the conversation's events, FTS rows, digest and inbox
  rows now (the customers plan's erase transaction, built early for one session).
- **Q4. The numbers.** **Recommended: 20 open and 200 in all per customer per bot; 64 unfinished messages per
  customer; no per-customer running-turn limit** (hazard 4). Alternative: count closed conversations against no cap
  (unbounded rows), or add a running-turn limit per customer in the dispatcher (engine change, its own step).
- **Q5. Where list, start and close are.** **Recommended: HTTP only (`/v1/conversations`); hellos only attach.**
  Alternative: `"conversation":"new"` in a hello, which needs a first frame telling the client the minted id, a new
  frame on both wires.
- **Q6. Refusing an unknown or closed conversation.** **Recommended: its own answer (404, close 4004, one socket
  line)**, since the token was genuine and says nothing an attacker could use. Alternative: the flat refusal every
  other failure gets, so the client cannot tell a dead conversation from a dead token.
- **Q7. Titles.** **Recommended: optional, set by the client at start, at most 100 characters, no rename; last
  activity read from the log.** Alternative: a rename route, or a title the server writes from the first message.
- **Q8. Telegram topics.** **Recommended: a later plan** (3h). Alternative: add it here as K8, touching the Telegram
  adapter, the inbox key and the reply path.
- **Q9. Recall of earlier conversations.** Serve writes digests under `global` and never reads them (2), so a new
  conversation gets the customer's facts but not "what we talked about in c1". **Recommended: a later plan** that
  passes `scope_for` to `write_session_digests`; it changes recall for every serve customer and across bots.
  Alternative: add it here as one step in `evolution`, `settings` and `app`.
- **Q10. The public items** of section 6. **Recommended: yes.**
- **Q11. Conversations are per bot.** A customer's list with `sales` does not show their conversations with
  `returns`; facts are shared anyway. **Recommended: yes**, it follows from every session starting with its bot.
- **Q12. The shared-token login and conversations.** **Recommended: a hello naming a conversation is refused** under
  the shared token. Alternative: ignore the field, as `session` is ignored under a verified token.
- **Q13. Closing ends the windows on it.** **Recommended: yes**, through `Hub::release_session`. Alternative: open
  windows keep talking until they disconnect, and the check happens at the next hello only.

## 8. Not verified

- No build or test was run; sizes and the "about 45 tests" are estimates.
- Telegram's private-chat topics (`message_thread_id` in private chats, the bot setting `has_topics_enabled`): taken
  from the owner's note, not checked against the Bot API documentation.
- That `list`'s `MAX(at)` per conversation stays cheap for a customer with long logs: it reads each session's events
  by key. K2's query-plan test checks the plan, not the time.
- That releasing a session's sinks closes a window cleanly (the writer ends on `None`, `chat.rs:243-246`, and the
  socket drops with no close frame). K5b's test decides whether a 4004 close frame is needed there too.
- D5's and D6's final code (still in the working tree and in `../ns_wt2`); 3g reads their plan rows and D2-D4's
  committed code.
- The customers draft's erase is described from its text only (`2026-12-08-customers-draft.md:155-158`, `388`).

## Progress

| Step | State | Commit | Notes |
|---|---|---|---|
| Plan | drafted 9 Dec | | Not reviewed. Questions Q1-Q13 open |
