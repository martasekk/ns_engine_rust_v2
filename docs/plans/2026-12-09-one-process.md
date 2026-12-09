# One process: the settings page inside serve, and one bot restarted instead of the server

Drafted 9 Dec 2026 from `docs/architecture.html` sections 10-12. **Approved 9 Dec: the owner took every recommended
answer, Q1-Q8.** Part D (every way in through the inbox) added the same day at the owner's word; Q9-Q13 also answered
with every recommendation. Not yet reviewed by a second agent. Branch `one-process` (from `main` at `c54a0ee`,
Telegram merged). This plan also carries the file-level plan for the architecture-cleanup plan's Phase 4
(`ns-settings`) and the `ns-admin` half of its Phase 5; that plan's rows point here, so there is one plan for each.

## 1. What the owner gets

- One program. `ns-app serve` also serves the settings page, on its own loopback-only socket. There is nothing else
  to start or supervise. `ns-app admin` stays as a page with no bots behind it, for a machine where serve is not
  running.
- A save applies at once and says what it did. The page shows "applied", or "needs a restart: [store] path", and the
  live state: each platform open or closed and why, the Telegram webhook as Telegram last confirmed it, each bot's
  inbox backlog, each bot running, restarting or refused with the reason.
- A bot is restarted on its own, never the server (owner, 9 Dec). Adding, changing (persona, flow, modules, model) or
  removing a bot rebuilds that bot only. Its waiting messages stay in its queue or the inbox, so no customer loses a
  message. A rebuild that fails leaves the old engine serving and shows why.
- A config that does not load does not lock you out. Serve opens the page first and serves it while the bots are
  refused, then loads them on the next save that fixes the files. A TOML syntax error no longer stops `ns-app admin`
  either (R2).
- Hand edits to the files take the same path as a save, through the file watcher, as WhatsApp and Telegram changes
  already do.
- Every message is stored before it runs (Part D, owner 9 Dec). Chat windows, `POST /v1/messages` and TCP clients
  take the path WhatsApp and Telegram already take: stored in `ns.sqlite`, then read by the bot. A crash loses no
  message from any way in, and a long engine swap never fills a bot's in-memory queue. A window that reconnects gets
  the replies it missed (D6).
- Still a full restart: the shared sections (listen addresses, `[store]`, `[llm]` provider and keys, `[serve] auth`
  and its keys, the turn ceiling). The page names them.

## 2. Where things stand (read 9 Dec on `main` at `c54a0ee`)

- `app/src/main.rs:37` parses `config.toml` before anything else and exits on an error, so `ns-app admin` (dispatched
  at line 69) never opens on a syntax error. `admin::config_toml` (`admin/mod.rs:886`) already falls back to defaults.
- `admin::run(root, listen)` (`admin/mod.rs:103`): a raw `TcpListener`, loopback refused otherwise, one bearer token
  per run printed in the link's fragment. Saves (`save_settings`, `add_bot`, `remove_bot`, `save_secret`) write with
  `std::fs` inside async handlers (`document::write`, `secrets.rs:197`), each under a `std::sync::Mutex` save lock.
- The page reaches into the rest of `app`: `config` (13 uses of `AppConfig`), `bots` (`load_bots`,
  `valid_library_name`, `bot_flow_root`, `apply_bot_model`, ...), `flowlib`, and for the Flows tab's test chat
  (`admin/try_chat.rs`, 2.2k lines) `client_for`, `env_override` and `factory::fact_scope`. The test chat builds its
  own `Engine` from `nsengine` parts with a scripted shop.
- `serve::serve_shard` (`serve.rs:53`) builds the whole process once: a hub queue per bot (`open_channel`), the
  resolver over every web bot (`factory::serve_resolver`, a fixed set), the platforms, both listeners, one
  `Dispatcher` per bot in a `JoinSet`, then the pumps, then the watch. Nothing can be added or replaced afterwards
  except the WhatsApp and Telegram endpoints' adapters.
- What stops a single-bot restart today:
  1. `Hub::open` (`channel-hub/src/queues.rs:38`) can open a queue after start, but there is no way to close one bot's
     queue.
  2. `Dispatcher::run` (`engine/src/dispatch.rs:287`) stops only when its channel closes. There is no "stop taking
     messages, finish the turns in flight" signal that leaves the queue for a successor.
  3. The running-bot list is fixed at start. The platforms leave a bot they do not run out (`left_out`), and the
     resolver's web-bot set is fixed in `Hs256Verifier::new` / `SharedTokenResolver::new`.
  4. A pump that finds no queue returns (`channel-http/src/pump.rs:161-170`) but stays in the endpoint's pump map, so
     `PlatformEndpoint::start` skips that bot forever after.
- The watch (`serve/watch.rs`) watches the working directory non-recursively for `config.toml` and `.env` only, and
  applies WhatsApp and Telegram. Persona files, flows and modules under `bots/<id>/` and the library are not watched.
- `factory.rs` (3k lines) holds both the decisions about what the files want (`whatsapp_wanted`, `telegram_wanted`,
  `platforms_on_reload`) and the engine building. The decisions are business logic in the binary, which the project's
  rules say must not grow.
- **The config model is built from infrastructure types.** `config.rs` holds `nsdatastore::DatastoreConfig` (line 94),
  `nscomponents_std::http_tool::HttpToolConfig` (line 12), and calls `nsllm::provider` (presets, shaping),
  `nsengine` (router, `RememberResidual`), `nsevolution` (`PassConfig`) and `nschannel_http` (two defaults). The
  cleanup plan puts `ns-settings` in the application layer, which may not depend on infrastructure. Moving the model
  as it is would break that rule; mapping every one of those types to plain data would be a rewrite of
  `config.rs`. Q8.
- `ns-registry` (cleanup Phase 5) is gone: the single-company plan removed the registry. Phase 5's `ns-registry` half
  is dropped.

## 3. Design

### 3a. Decide in `ns-settings`, do in `app`

The new library crate `ns-settings` (`crates/settings`; a configuration layer beside the binary, Q8)
holds everything about what the files say
and want: the config model, the bot set, the page's field schema, TOML editing, the `.env` format, and the pure
"wanted" functions. It never builds an engine, opens a socket or spawns a task. It does read the files itself, with
`std::fs`, as `app` does today (Q2); every async caller runs it in `spawn_blocking`.

Its new piece is the bot diff:

```rust
pub struct BotDiff { pub added: Vec<BotConfig>, pub changed: Vec<(BotConfig, Vec<ChangedPart>)>, pub removed: Vec<BotId> }
pub enum ChangedPart { Persona, Flow, Modules, Model, Web, Platforms, Other(String) }
pub fn bot_diff(running: &[BotConfig], wanted: &[BotConfig]) -> BotDiff
pub fn needs_restart(running: &AppConfig, wanted: &AppConfig) -> Vec<SharedPart>
```

`BotId` is the newtype the rules ask for; today a bot id is a `String`. It is introduced in `ns-settings` and used at
the new boundaries only (Q7).

`app` keeps the doing: `factory::build_engine`, the listeners, the tasks, the adapters. `app/src/serve` turns a
`BotDiff` into runtime changes (3b).

### 3b. Bot runtimes

A bot at runtime is a `BotRuntime` (`app/src/serve/runtimes.rs`, `pub(super)`): its hub queue's channel, its engine,
its dispatcher task with a stop sender, and its pumps. `Runtimes` holds them by id, plus the shared parts (hub, store,
`ShardSlots`, listener address, the resolver, the platform endpoints). Its one entry point is
`Runtimes::apply(diff) -> Applied`, called by one long-lived reconcile task fed over an `mpsc`, so two saves never
apply at once.

- **Added:** open its hub queue, build its engine (a failure is reported and nothing else changes), spawn its
  dispatcher, start its pumps, requeue its inbox rows handed over before, then put it in the running set the
  platforms and the resolver read.
- **Changed:** build the new engine first; if that fails the old one keeps serving and the page says why. Then send
  the old dispatcher its stop: it stops reading the queue, closes its sessions' mailboxes, and lets every turn in flight
  and every message already in a mailbox finish (the path `Dispatcher::close` already takes). When it returns, start
  the new dispatcher on the same channel. Messages arriving meanwhile wait in the hub queue or the inbox. A session
  never has turns in two engines at once, because the new dispatcher starts only after the old one returned.
- **Removed:** take it out of the running set (the platforms close its routes and the resolver refuses its
  tokens), stop its dispatcher as above, then close its hub queue. Its inbox rows stay, as for a closed platform.
- A changed shared section is not applied. It is reported as "needs a restart" by name.

Engine change (B1): `Dispatcher::run_until(self, stop: impl Future<Output = ()>) -> Result<(), EngineError>`, with
`run` becoming `run_until(pending())`. On `stop` it drops its pending `recv` (an mpsc `recv` is cancel-safe, and so is
`BotChannel::recv`'s lock-then-recv) and takes the `close` path. No message is taken from the queue after the stop.

Hub change (B2): `Hub::close_queue(bot) -> bool`. It removes the queue so `sender_for` is `None`; the `BotChannel`
reports `Closed` once drained.

Pump change (B2): a pump that ends because its bot has no queue removes itself from the pump map, so a later `start`
for that bot spawns a new one.

Resolver (B3): `serve/auth.rs` holds the current resolver behind a lock that is never held across `.await`, and
implements `IdentityResolver<Hello>` by delegating. `Runtimes` swaps it when the web bots or their keys change. An
open window of a removed bot gets no more replies, and its next message is refused because the hub has no queue.

### 3c. The watcher widens

The watch also watches, recursively, `bots/` and the library folders `[library]` names, and waits for the files to
settle (`SETTLE`, 300 ms, as now). A change there, or a change to `config.toml` or `.env`, sends one reconcile. The
evolution pass's own files (each bot's `learned` and `ledger` paths) are ignored, so a pass never rebuilds its own bot
(hazard 2).

### 3d. The control plane in serve

- `ns-admin` (`crates/admin`, http_api layer, D7b) holds today's `app/src/admin` routes, page assets, file stores and
  the save lock. Its file writes run in `spawn_blocking` (cleanup finding F22).
- The test chat's engine needs `app`'s client plumbing. `ns-admin` defines one port, `TryChatEngines` (Q6), with
  `build(&self, bot, flow_set) -> Result<Engine, TryError>`. `app` implements it with today's `try_chat` building
  code. `ns-admin` depends on `nsengine` for the `Engine` type, not on `app`.
- `ns_admin::serve(listener, root, token, hooks)` replaces `admin::run`. `hooks` is an `Arc<dyn ControlHooks>` (Q6):
  `after_save(&self, what: Saved) -> Applied`, and `live(&self) -> LiveState`. Under serve, `after_save` sends the
  reconcile and waits (5 s at most) for its `Applied`. Under `ns-app admin`, a no-op says "saved; serve applies it
  when it runs". The watcher sees the same write a moment later; applying an unchanged state is a no-op (3b
  compares with what runs), so the second trigger costs one diff.
- Boot order in serve: (1) bind the control plane on `[admin] listen` (new key, default `127.0.0.1:7777`, loopback
  only, no `allow_remote`); (2) load the config and bots; (3) on success, the data plane exactly as today; on failure,
  keep the page up, show the error, and retry the load after each save or file change (Q4).
- `main.rs`: `ns-app admin` is dispatched before the config parse; serve's parse error goes to the control-plane-only
  mode instead of `exit(1)` (subject to Q4).

### 3e. Who may open the page (Q3)

The page has to outlive one run now, so the per-run token goes. Recommended: a persistent random token in `.env`
(`NS_ADMIN_TOKEN`, minted by serve on first start if unset, never printed into a log), sent as the same bearer header
the page uses today. `ns-app admin-link` prints the link with the token in the fragment. A bearer header, not a cookie,
means a cross-site page cannot make the browser send it, so there is no CSRF to defend against, and no new
dependency. Removing the variable and restarting rotates it. Still loopback only. This replaces the doc's password
hash, cookie and CSRF tokens; that option needs a password-hashing crate and more code for no gain on loopback.

### 3f. Every way in through the inbox (Part D)

Today only the platforms store a message before it runs. Chat windows (`channel-http/src/chat.rs:193`),
`POST /v1/messages` (`messages.rs:71`) and TCP (`channel-tcp/src/listener.rs:356`) hand it straight to the bot's
queue in memory (64 deep). Part D sends them through the inbox too, so taking a message in and running it are apart
for every way in, as they already are for the platforms.

- **Core (D1).** `InboxMessage` describes where a message came from with an enum instead of platform-only fields:

  ```rust
  pub enum InboxFrom {
      /// A platform customer: the session is worked out when the row is taken (today's rows).
      Platform { platform: String, customer: String, phone: Option<String>, business: String },
      /// A way in that already resolved the session at its hello: a chat window, a request, a socket.
      Session { channel: String, session: SessionId },
  }
  pub struct InboxMessage { pub bot: String, pub message_id: String, pub from: InboxFrom,
                            pub text: String, pub answer: Option<chat::Answer>, pub at: u64 }
  ```

  `answer` carries a press or a form (chat-elements plan), which a window sends and `InboxMessage` cannot hold today.
  `Inbox::replied` takes the conversation as `&InboxFrom` instead of `platform, customer`. Nothing else in the port
  changes: handled-or-not is still read from the conversation log.
- **Store (D2).** The `inbox` table gains `session TEXT` and `answer TEXT` (JSON), added the way `phone` was
  (`ADD COLUMN` when missing; Q9). A session row stores `platform` = its channel (`web`, `http`, `tcp`),
  `customer` = the session's subject, `business` = empty. Existing rows read as `Platform`.
- **Message ids.** A platform's id dedupes its retries. A window or socket has none, so the hub mints one from the
  session, the receive time and a per-process counter. `POST /v1/messages` may send its own `message_id`, so a client
  retrying after a timeout is stored once (Q11).
- **Hub (D3).** `Hub::with_inbox(inbox)` and `Hub::take_in(bot, channel, incoming)`: it stores the row and wakes that
  bot's session pump. A hub built without an inbox (the terminal, tests) hands over directly, as now. The session pump
  (one per bot, in `channel-hub`) reads that bot's session rows in order, claims each, and hands it to the bot's queue.
  When a reply is delivered to a session with a queued row, the hub calls `replied`: `Delivered` when a window took it,
  `Abandoned` when none did. In both cases the reply is in the log.
- **Channels (D4).** The three call sites change from `sender_for` plus `hand_over` to `take_in`. `POST
  /v1/messages` still waits for its reply up to `reply_timeout_ms`; a 504 now means the message is stored and will be
  answered.
- **Serve (D5).** The hub gets the store's inbox. Each `BotRuntime` (3b) starts and stops its session pump with its
  platform pumps. `requeue_inbox` at start already covers every row, so a session row handed over before a crash runs
  again after the restart.
- **Missed replies (D6, Q12).** A window's or socket's hello may carry the number of replies it has shown on that
  session. Serve then sends the later replies from the conversation log before anything new. Without this, a reply
  to a message stored before a crash is only in the log.

## 4. Hazards

1. **Two engines on one session.** The new dispatcher starts only after the old one returned (3b). Test: a session
   with a turn in flight during a change gets its next turn from the new engine, after the first reply.
2. **Evolution rebuilding its own bot.** The pass writes `learned` and the ledger under the watched folders. Ignored
   by path (3c). Test: a write to the learned file triggers no reconcile.
3. **A long drain.** A turn can take up to `reply_timeout_ms` (120 s). Messages wait meanwhile and the page shows
   "restarting <bot>". A second change to the same bot during a drain waits for the first to finish.
4. **Blocking file work on serve's workers.** Every `ns-settings` read and `ns-admin` write goes through
   `spawn_blocking`. The page is a few saves an hour, so this is a correctness rule, not a performance one.
5. **The page on the public listener.** Separate socket, its own loopback check (as `admin::run` has now), no
   `allow_remote`. Test: a non-loopback `[admin] listen` is refused at start by name.
6. **A broken save while serving.** The bots keep running as they are; the page shows the error. That is what the watch
   does today for WhatsApp ("Keep"). Only the boot, with nothing running yet, serves the page alone.
7. **An unattended start with a broken config staying "up".** A supervisor would see a live process and never restart
   it. Q4: exit unless started from a terminal, with flags to override.
8. **A removed bot's open windows.** Its sockets stay open until the client closes them; their messages are refused.
   Recorded, not changed.
9. **Re-adding a bot whose rows were handed over** before it was removed: the add requeues them (3b), as start does.
10. **A chat message answered twice.** A crash after the reply reached the window but before `replied` was written
    leaves the row queued; at the restart `claim` finds its turn in the log with a reply and gives `Resend`, so the
    same text goes again, once, to whoever holds the session, and no turn runs twice. Recorded, as for WhatsApp.
11. **Order within a session.** A session's messages come from one way in and go through one pump in row order, so a
    window's two quick messages keep their order. Test: two messages stored together run in order.
12. **Latency.** A chat message now costs a store write, a wake and a claim before its turn: a few milliseconds
    against a turn of seconds. Measured in D5's test and reported, not assumed.
13. **The 24-hour limit** (`MAX_AGE_MS`) applies to session rows too: a window message stored before a long outage is
    given up after a day, as a platform message is.

## 5. Steps

Each step is one commit on `one-process` with `node scripts/verify.mjs` green and a row in the progress table below.
Fast loop: `cargo check -p <crate>` and `cargo test -p <crate>` with `--target-dir` and `-j 8`. Moves are separate
commits from changes, so a reviewer can read the move as a move.

| Step | Crates | What |
|---|---|---|
| S0 | `app` (`main.rs`) | `ns-app admin` dispatched before the config parse, so a syntax error no longer locks it out (R2). Test: a temp folder with a broken `config.toml`; the admin dispatch is reached. Small, and useful on its own |
| A1 | new `ns-settings`, `app` | Move `config.rs` (the config model and sections). `SettingsError` replaces the `Result<_, String>` validators. `app` keeps its paths with `use nssettings::config` re-exports, so callers do not change in this commit. `check-deps` gains the `ns-settings` rule (Q8: a configuration layer beside the binary that may use the infrastructure crates for their config types, and that only `ns-app` and `ns-admin` may depend on) |
| A2 | `ns-settings`, `app` | Move `bots.rs` (`BotConfig`, `load_bots`, `BotError` into `SettingsError`) and the parts of `flowlib.rs` it needs. `datastore_of` moves with it under Q8 as recommended, and stays in `app` otherwise |
| A3 | `ns-settings`, `app` | Move `admin/schema.rs`, `admin/document.rs` and the format half of `admin/secrets.rs`. The admin save rules `make_default`, `a_usable_name`, `to_bot_setting` (marked `shortcut:` 7 Dec) get typed errors |
| A4 | `ns-settings`, `app` | Move the wanted-state decisions out of `factory.rs`: `whatsapp_wanted`, `telegram_wanted`, `platforms_on_reload` and their state types, returning plain data. The adapter is still made in `app`. New `bot_diff`, `needs_restart`, `BotId` |
| A5 | `app`, `clippy.toml` | Phase 4's environment rule: `app` reads the environment in one function and passes the values in; `disallowed-methods` for `std::env::var` and `var_os`, allowed on that function and pointer's two bins |
| B1 | `engine` | `Dispatcher::run_until(stop)`. Tests: no message taken after the stop; turns in flight and mailbox messages finish; a successor dispatcher on the same channel gets the rest in order |
| B2 | `channel-hub`, `channel-http` | `Hub::close_queue`; a pump with no queue leaves the pump map. Tests: a closed queue's channel drains then reports `Closed`; `start` after that spawns a new pump |
| B3 | `app` (`serve/auth.rs`) | The swappable resolver. Test: a token for a bot added after start is accepted; a removed bot's is refused |
| B4 | `app` (`serve.rs`, new `serve/runtimes.rs`) | `BotRuntime`, `Runtimes::apply`, the reconcile task; `serve_shard` builds its bots through `apply` from an empty set, so start and change share one path. The running set the platforms read becomes the runtimes'. Tests (temp folder, deadlines, as W4): add a bot and it answers; change a persona and the next turn uses it; a failing build keeps the old engine; remove a bot and its messages wait in the inbox; hazard 1's test |
| B5 | `app` (`serve/watch.rs`) | Recursive watch of `bots/` and the library, the reconcile on any change, evolution's files ignored, "needs a restart" lines for shared sections. Tests: hazard 2; a persona file edit rebuilds only that bot |
| C1 | new `ns-admin`, `app` | Move `app/src/admin` (except the test chat's engine building) into `ns-admin` as a move. `TryChatEngines` is implemented in `app`. File writes into `spawn_blocking`. `ns-app admin` runs it as before |
| C2 | `ns-admin`, `app` | `ControlHooks`, `[admin] listen`, serve binds the control plane first, the control-plane-only mode when the bots do not load (Q4), `after_save` and `live`. Tests: a save under serve applies and returns `Applied`; a broken config at start serves the page, and a fixing save starts the bots |
| C3 | `ns-admin`, `app` | The persistent token and `ns-app admin-link` (Q3). Tests: the token survives a restart; no token, a wrong one, and one in a cookie are refused |
| C4 | `ns-admin` (page), docs | The page shows "applied" or "needs a restart: ...", and the live state. `connecting-clients.md`, `config.example.toml`, the ADR for the single-SQLite ceiling (Q5, the first file in `docs/decisions/`). Manual check (the owner's) |
| D1 | `core`, `memory-sqlite`, `channel-http` | `InboxFrom`, `InboxMessage.answer`, `replied(&InboxFrom, ...)`. The WhatsApp and Telegram adapters build `InboxFrom::Platform`; behaviour unchanged. Existing tests that build an `InboxMessage` change their setup to the new shape, with no assertion changed (Q10). The test double `MemoryInbox` (`channel-http/tests/wire.rs:621`) records `replied` calls as tuples its assertions index (`replied()[0].3`); it maps `InboxFrom` back to the same tuple, so those assertions stay as they are |
| D2 | `memory-sqlite` | The `session` and `answer` columns (Q9), stored and read back; `claim` uses the stored session for a session row. Tests: an inbox from before D2 opens and reads as before; a session row with an answer round-trips; a retried `message_id` is stored once |
| D3 | `channel-hub` | `Hub::with_inbox`, `take_in`, the session pump, `replied` on delivery. Tests: a message taken in runs once and its row is done; with no window it is `Abandoned` and the reply is in the log; a hub with no inbox hands over as before; hazard 11 |
| D4 | `channel-http`, `channel-tcp` | The three call sites use `take_in`; `POST /v1/messages` takes an optional `message_id` (Q11). Tests: a window, a request and a socket message are each stored before they run; a request retried with its id runs once |
| D5 | `app` (`serve.rs`, `serve/runtimes.rs`) | Serve builds the hub with the inbox; runtimes start and stop session pumps. Tests: a chat message taken before a crash is answered after the restart (the restart harness gains a session case beside its WhatsApp one); a message sent during a bot's engine swap is answered by the new engine; hazard 12's timing |
| D6 | `identity` (`Hello`, `vocabulary.rs:105`), `channel-http`, `channel-tcp`, `app` | Missed replies on reconnect (Q12): the hello's optional shown-count; the later replies sent from the log first. Tests: a window that reconnects after a reply it did not see gets it, once; a window that saw everything gets nothing extra |

About 35 new tests for Parts A-C and about 15 for Part D. No existing assertion changes. Moves keep tests with their
code, so A1-A4 and C1 move test modules and change only their `use` lines; if any assertion would have to change, the
step stops and asks.

**New crates:** `ns-settings`, `ns-admin`. **New dependencies:** none (`toml`, `toml_edit`, `serde`, `notify` are
already in the workspace). **New public items** (Q7): everything moved into the two crates becomes `pub` in them; new
are `BotDiff`, `ChangedPart`, `SharedPart`, `BotId`, `bot_diff`, `needs_restart`, `SettingsError`, `TryChatEngines`,
`ControlHooks`, `Saved`, `Applied`, `LiveState`, `ns_admin::serve`, `Dispatcher::run_until`, `Hub::close_queue`; Part
D: `InboxFrom`, the changed `InboxMessage` and `Inbox::replied`, `Hub::with_inbox`, `Hub::take_in` and its error, and
the hello's shown-count.

## 6. Questions for the owner

Q1-Q8 answered 9 Dec: every recommendation taken (order S0, A, B, C; `ns-settings` reads its own files; a persistent
bearer token and `ns-app admin-link`; the page kept up only when started from a terminal; the single-SQLite ADR; the
two `ns-admin` ports; the public items; `ns-settings` in a configuration layer beside the binary).

- **Q1. Order.** **Recommended: S0, then A (`ns-settings`), then B (one bot restarted), then C (the page in serve).**
  Part D (added later the same day) comes after B, since its pumps start and stop with B's bot runtimes; it does not
  depend on C.
  A first keeps new decision code out of `app`, as the project rules ask; B works with hand edits and with the
  separate page before C lands. Alternative: B first, inside `app`, for the bot restart a week sooner. That needs your
  explicit exception to "app: do not add more", and A then moves more code.
- **Q2. `ns-settings` reads its files itself** with `std::fs`, and async callers use `spawn_blocking`. **Recommended:
  yes.** A file port would be a trait with one implementation.
- **Q3. Who may open the page.** **Recommended: a persistent bearer token in `.env` and `ns-app admin-link`** (3e).
  Alternative: the doc's password hash, cookie and CSRF tokens, with a new password-hashing dependency.
- **Q4. When the config does not load at start.** **Recommended: serve keeps the page up when started from a
  terminal and exits as today when not** (a service), with `--keep-up` and `--strict` to override. Alternative: always
  keep up.
- **Q5. One process, one SQLite file as the ceiling.** **Recommended: accept it and record it as an ADR** (C4).
- **Q6. The two ports in `ns-admin`:** `TryChatEngines` (the test chat's engine, built by `app`) and `ControlHooks`
  (what a save applied, and the live state). **Recommended: yes.** Without the first, the test chat stays in `app` and
  the page is split across two crates.
- **Q7. Public items and types** listed under section 5, and `BotId` at the new boundaries only (the rest of the
  code keeps `String` ids until a later pass). **Recommended: yes.**
- **Q8. Which layer `ns-settings` is in** (section 2: the config model is made of infrastructure types).
  **Recommended: a configuration layer beside the binary.** It may depend on the infrastructure crates for their
  config types, and only `ns-app` and `ns-admin` may depend on it; `check-deps` enforces both. The cleanup plan
  placed it in the application layer; that holds only after a rewrite of `config.rs` into plain data, which is not in
  this plan. Alternative: that rewrite first, as its own plan.
Q9-Q13 answered 9 Dec: every recommendation taken (the two inbox columns; test setup of `InboxMessage` changed with
no assertion changed; an optional client `message_id`; missed replies on reconnect in this plan; the `InboxFrom`
enum).

- **Q9. The inbox table gains two columns** (`session`, `answer`), added at open when missing, as `phone` was. No
  row is rewritten; old rows read as platform rows. **Recommended: yes.**
- **Q10. Existing tests that build an `InboxMessage`** change how they build it (the new `from` and `answer`
  fields), with no assertion changed. **Recommended: yes**; each such test is listed in D1's progress row.
- **Q11. `POST /v1/messages` may send a `message_id`**, so a retry is stored once. **Recommended: yes**, optional;
  without it the hub mints one and a retry is a second message.
- **Q12. Missed replies on reconnect (D6)** in this plan. **Recommended: yes**: without it, a crash-safe chat message
  is answered into the log where the person never sees it. It changes the hello of the chat window and the socket,
  both optional fields, so old clients keep working.
- **Q13. One enum for where a message came from** (`InboxFrom`) rather than optional fields on today's struct.
  **Recommended: the enum**: the rules ask for states as enums, and a platform row and a session row need different
  fields.

## 7. Not verified

- The A-step sizes: `config.rs` (3.1k lines), `bots.rs` (1.9k) and `admin/` (9.2k with the test chat) were counted,
  but whether `flowlib.rs` splits cleanly between `ns-settings` and `ns-admin` is decided at A2 by reading it.
- That `notify` 9.0.0's recursive watch on Windows reports edits under `bots/` reliably. Checked at B5 with a test;
  the non-recursive watch is what W4 tested.
- How long a real drain takes with the production model: measured in the manual check.
- `docs/architecture.html` was written from the code on 9 Dec and is not checked line by line against this plan.

**Progress**

| Step | State | Commit | Notes |
|---|---|---|---|
| Plan | drafted 9 Dec | `2f8e048` | |
| Owner's answers | done 9 Dec | | Q1-Q8: every recommendation taken |
| Part D drafted | done 9 Dec | `d40065f` | every way in through the inbox, added at the owner's word |
| Owner's answers, Part D | done 9 Dec | | Q9-Q13: every recommendation taken |
| Independent review | done 9 Dec | | Opus (Fable out of credits). Verdict: rework. 7 must-fix (M1 serve ends when the dispatchers do; M2 requeue covers every bot and comes after the pumps; M3 an idle pump never leaves the map; M4 `bot_diff` sees every bot changed; M5 inbox rows keyed by way in, not session; M6 presses and forms never match their turn; M7 client `message_id` collides), 12 should-fix, including S5: D1 and B5 change two existing assertions (`wire.rs:698`, `watch/tests.rs:452`), which needs the owner's yes. Spot-checked M1, M2, M5, M6, S1, S5 against the code: they hold. Full text: `2026-12-09-one-process-review.md`. The plan is not yet revised; no step starts before it is |
