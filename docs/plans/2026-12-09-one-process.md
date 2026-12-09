# One process: the settings page inside serve, and one bot restarted instead of the server

Drafted 9 Dec 2026 from `docs/architecture.html` sections 10-12. **Approved 9 Dec: the owner took every recommended
answer, Q1-Q8.** Part D (every way in through the inbox) added the same day at the owner's word; Q9-Q13 also answered
with every recommendation. **Independent review 9 Dec: rework** (`2026-12-09-one-process-review.md`). **Revised 9 Dec
to the review. The owner answered Q14-Q22 the same day: every recommendation taken. The open points of section 7
were then checked against the code (section 7 says what each check found). The plan is approved; the next step is
S0.** Branch `one-process` (from `main` at `c54a0ee`,
Telegram merged). This plan also carries the file-level plan for the architecture-cleanup plan's Phase 4
(`ns-settings`) and the `ns-admin` half of its Phase 5; that plan's rows point here, so there is one plan for each.

## Start here (for the session that builds this)

- **State.** Nothing is built. Branch `one-process`, plan commits only, not pushed. `main` is at `c54a0ee`.
  `ns-app serve` may still be running in a terminal for the owner's Telegram test; leave it alone.
- **Every question is answered** (Q1-Q22, section 6). Do not ask them again. Ask only when a step meets something
  this plan does not cover, or when an existing assertion other than `watch/tests.rs:452` would have to change.
- **Order.** S0, A0, A1, A2, A3, A4, A5a, A5b, A5c, B1, B2, B3, B4a, B4b, B5, C1, C1b, C2a, C2b, C3, C4, D1, D2, D3, D4,
  then D5 and D6 together (Q1). Part D needs B and not C, so it may go before C if the owner asks.
- **Each step** is one commit with `node scripts/verify.mjs` green, its output pasted in the summary, a row in the
  progress table at the end of this file, and the index row in `docs/plans/README.md` updated the same day.
- **First step, S0.** In `app/src/main.rs` the `admin` dispatch (the block starting "`ns-app admin [host:port]`",
  about line 65) sits after the `config.toml` parse that exits on an error (lines 37-43). Move the dispatch above
  the parse, after `load_into_environment` and the `args` line. Nothing in the block uses `cfg`. Add the test in
  the S0 row.
- **Read before a part:** section 3 for the design, section 4 for the hazards each test must cover, and the review
  (`2026-12-09-one-process-review.md`) for the line references behind each fix.

## 0. What the review changed

All 7 must-fix and all 12 should-fix findings are taken in. Where each one landed:

| Finding | Where it is answered |
|---|---|
| M1 serve ends when its dispatchers do | 3b "Who keeps serve alive"; step B4a |
| M2 the requeue covers every bot and comes after the pumps | 3b "Added"; `requeue_inbox_for`, step B2 |
| M3 an idle pump never leaves the map | 3b "Pump change"; step B2; hazard 9 |
| M4 `bot_diff` sees every bot as changed | 3a "What the diff compares"; step A4 |
| M5 rows keyed by the way in | 3f "One conversation per session"; step D2 |
| M6 presses and forms never match their turn | 3f "A press or a form"; step D2 |
| M7 client `message_id` collides | 3f "Message ids" and "A retried request"; steps D2, D4; Q19 |
| S1 page saves hide `.env` edits | 3d "Secrets under serve"; step C2b |
| S2 a swapped resolver on a public socket | 3b "Resolver"; step B3; Q18 |
| S3 messages lost on removal | 3b "Removed"; step B2's test |
| S4 one task serialises every drain | 3b "One reconcile task, one task per bot"; hazard 3 |
| S5 existing assertions | `wire.rs:698` no longer changes (3f, `replied` keeps its signature); `watch/tests.rs:452` is Q14; `BotError` keeps its name (A2); the validators keep `String` (A1, Q15) |
| S6 A5 under-scoped | steps A5a, A5b, A5c |
| S7 the boot | 3d "Boot order" to "One bot that does not build"; Q17 |
| S8 the save lock and `.await` | 3d "The save lock"; step C1b |
| S9 the token's randomness | 3e; Q16 |
| S10 reply bookkeeping | 3f "Who calls `replied`" and "Missed replies"; Q20 |
| S11 the inbox grows without bound | 3f "The inbox stays bounded"; Q22 |
| S12 step size | B4 is B4a and B4b; C2 is C2a and C2b; C1b split off; D1 says what the store does before D2 |

Two places where the revision does not take the review's own fix, both to change less:

- **S5, `wire.rs:698`.** The review assumed `replied` would take `&InboxFrom`. With a session's rows keyed by the
  session id (M5), `replied` can keep today's signature, so that assertion is left alone.
- **S10, missed replies.** The review proposed an event id on every reply frame and in the hello. That needs the
  `Channel` port and the hub's `Outgoing` to carry the id. The inbox's row state already says which replies nobody
  saw, so D6 reads that instead (3f, Q20).

## 1. What the owner gets

- One program. `ns-app serve` also serves the settings page, on its own loopback-only socket. There is nothing else
  to start or supervise. `ns-app admin` stays as a page with no bots behind it, for a machine where serve is not
  running.
- A save applies at once and says what it did. The page shows "applied", or "needs a restart: [store] path", and the
  live state: each platform open or closed and why, the Telegram webhook as Telegram last confirmed it, each bot's
  inbox backlog, each bot running, restarting or refused with the reason.
- A bot is restarted on its own, never the server (owner, 9 Dec). Adding, changing (persona, flow, modules, model) or
  removing a bot rebuilds that bot only. Its waiting messages stay in its queue or the inbox, so no customer loses a
  message. A rebuild that fails leaves the old engine serving and shows why. One bot finishing its turns holds up
  no other bot.
- A config that does not load does not lock you out. Serve opens the page first and serves it while the bots are
  refused, then loads them on the next save that fixes the files. A TOML syntax error no longer stops `ns-app admin`
  either (R2).
- Hand edits to the files take the same path as a save, through the file watcher, as WhatsApp and Telegram changes
  already do.
- Every message is stored before it runs (Part D, owner 9 Dec). Chat windows, `POST /v1/messages` and TCP clients
  take the path WhatsApp and Telegram already take: stored in `ns.sqlite`, then read by the bot. A crash loses no
  message from any way in, and a long engine swap never fills a bot's in-memory queue. A window that reconnects gets
  the replies nobody saw, as text (D6).
- Still a full restart: the shared sections (listen addresses, `[store]`, `[llm]` provider and keys, `[serve] auth`
  and its keys, the turn ceiling). The page names them.

## 2. Where things stand (read 9 Dec on `main` at `c54a0ee`)

- `app/src/main.rs:37` parses `config.toml` before anything else and exits on an error, so `ns-app admin` (dispatched
  at line 69) never opens on a syntax error. `admin::config_toml` (`admin/mod.rs:886`) already falls back to defaults.
- `admin::run(root, listen)` (`admin/mod.rs:103`): a raw `TcpListener`, loopback refused otherwise, one bearer token
  per run printed in the link's fragment. Saves (`save_settings`, `add_bot`, `remove_bot`, `save_secret`) write with
  `std::fs` inside async handlers (`document::write`, `secrets.rs:197`), each under a `std::sync::Mutex` save lock.
- The page reaches into the rest of `app`: `config` (about 64 uses of `AppConfig`, 13 of them in `schema.rs`), `bots` (`load_bots`,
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

Revised 9 Dec to the review. Each paragraph that answers a finding names it (M1-M7, S1-S12).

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

What the diff compares (M4):

- **Equality.** `BotConfig`, `AppConfig` and the section structs in `config.rs` gain `#[derive(PartialEq)]`. The one
  foreign field type without it is `nscomponents_std::http_tool::HttpToolConfig` (`config.rs:12`), so A4 also adds
  the derive there, in `ns-components-std`. `DatastoreConfig` and `FlowDef` already have it.
- **The same overrides on both sides.** Serve applies `NS_PROVIDER`/`NS_MODEL` and `check_trace_dir` to each bot
  before it builds (`serve.rs:64-76`). That becomes one function, `normalise`, run on the wanted set before every
  diff. `Runtimes` keeps each running bot's normalised `BotConfig`, and the diff is between those and the wanted
  ones. Without this every reconcile would rebuild every bot.
- **File contents are already in the config (checked 9 Dec).** `load_bots` reads the persona and the modules into
  the config (`bots.rs:536-559`) and the named flow into `app.resolved_flow` (`bots.rs:599-640`).
  `factory::build_engine` reads no flow file itself (`factory.rs:1091`). So comparing two loaded `BotConfig`s sees an
  edit to any of those files, and no separate file list is needed.
- **One file the build reads is left out on purpose:** the learned rules (`factory.rs:1362`,
  `evolution.learned_path`). The evolution pass writes it, and a pass must not rebuild its own bot (hazard 2).

`BotId` is the newtype the rules ask for; today a bot id is a `String`. It is introduced in `ns-settings` and used at
the new boundaries only (Q7).

`app` keeps the doing: `factory::build_engine`, the listeners, the tasks, the adapters. `app/src/serve` turns a
`BotDiff` into runtime changes (3b).

### 3b. Bot runtimes

A bot at runtime is a `BotRuntime` (`app/src/serve/runtimes.rs`, `pub(super)`): its hub queue's channel, its engine,
its dispatcher task with a stop sender, its pumps, and its normalised `BotConfig`. `Runtimes` holds them by id, plus
the shared parts (hub, store, `ShardSlots`, listener address, the resolver, the platform endpoints).

**Who keeps serve alive (M1).** `run_all` and its test stay as they are. What changes is what is in its `JoinSet`:
one long-lived task, the reconcile task, in place of one task per dispatcher. The reconcile task owns the dispatcher
tasks in its own set.

- It ends `Ok` only when the hub has shut down (the listeners were dropped).
- A dispatcher that ends with `Err`, or whose task fails, makes the reconcile task end with that bot's error, so
  `run_all` stops serve with the same status as today (`serve.rs:607-651`).
- A dispatcher that ends because the runtimes asked it to (a change or a removal) is expected and ends nothing.
- So an empty bot set, the page-only mode (3d) and the gap in a one-bot swap all leave serve running.

**One reconcile task, one task per bot (S4).** The reconcile task is fed over an `mpsc`. It loads the wanted state,
diffs, and hands each bot's change to that bot's own task. A bot's task applies its changes one after another; it
keeps only the newest wanted state while it is busy. So one bot's 120 s drain holds up neither another bot's change
nor the page. `Applied` says, per bot: `Unchanged`, `Applied`, `Restarting` (its old turns are still finishing) or
`Refused(reason)`.

- **Added.** In this order: open its hub queue; build its engine (a failure is `Refused` and nothing else changes);
  spawn its dispatcher; put back to waiting the inbox rows that were handed to this bot before
  (`requeue_inbox_for(bot)`, M2); start its pumps; put it in the running set the platforms and the resolver read.
  The requeue covers this bot's rows only and comes before its pumps start, as `start_pumps` does today
  (`serve.rs:425-428`). Serve's start goes through the same path, so the all-bots `requeue_inbox` is no longer
  called by serve.
- **Changed.** Build the new engine first; if that fails the old one keeps serving and the bot is `Refused` with the
  reason. Then send the old dispatcher its stop: it stops reading the queue, closes its sessions' mailboxes, and lets
  every turn in flight and every message already in a mailbox finish (the path `Dispatcher::close` already takes).
  When it returns, start the new dispatcher on the same channel. The pumps keep running: messages arriving meanwhile
  wait in the hub queue or the inbox. A session never has turns in two engines at once, because the new dispatcher
  starts only after the old one returned.
- **Removed (S3, M3).** In this order: take it out of the running set (the platforms close its routes and the
  resolver refuses its tokens); stop its pumps (below); close its hub queue; let its dispatcher run until the queue
  reports `Closed`, with no stop signal. So every message already in the 64-deep queue is answered by the old engine,
  and a sender parked on the full queue gets through before the channel ends. Rows still waiting in the inbox stay
  there, as for a closed platform.
- A changed shared section is not applied. It is reported as "needs a restart" by name.

Engine change (B1): `Dispatcher::run_until(self, stop: impl Future<Output = ()>) -> Result<(), EngineError>`, with
`run` becoming `run_until(pending())`. On `stop` it drops its pending `recv` and takes the `close` path. No message
is taken from the queue after the stop. Its doc says it needs a channel whose `recv` is cancel-safe
(`dispatch.rs:289-293` explains why `CliChannel`'s is not); the hub's `BotChannel::recv` is. The stop also waits for
an evolution pass that is running, because the pass runs inside the loop (`dispatch.rs:313`); hazard 3.

Hub change (B2): `Hub::close_queue(bot) -> bool`. It removes the queue so `sender_for` is `None`. The `BotChannel`
reports `Closed` once it is drained and every sender clone taken before the close has been dropped.

Pump change (B2, M3): `PlatformEndpoint::stop(bot)`. It takes the bot's entry out of the pump map and tells that pump
to end after the row it holds. An idle pump is woken so it ends at once. A pump that ends on its own (no queue, or a
failed hand-over, `pump.rs:161-170` and `192-197`) removes its own entry, but only if the entry is still its own
(`Arc::ptr_eq`), so a pump from a re-add is never removed by the old one. A later `start` for that bot spawns a new
pump, which reads from the first row again.

Resolver (B3, S2): `serve/auth.rs` holds the current resolver behind a lock that is never held across `.await`, and
implements `IdentityResolver<Hello>` by delegating. `Runtimes` swaps it when the web bots or their keys change. Its
`loopback_only()` and `describe()` are fixed when it is made, from `[serve] auth`, and never read from the resolver
inside: shared-token auth is loopback-only whether or not a web bot exists yet. The listeners check that once, at
bind (`server.rs:178`, `listener.rs:185`), so a swap can never put a shared-token login on a public socket.

Checked 9 Dec: `[serve] listen` is already refused off loopback under shared-token auth whether or not a web bot
exists (`factory::check_serve_address`, `factory.rs:820-837`). The gap is `[http] listen` only: public, with
`[http] allow_remote`, and no web bot, `check_address` (`server.rs:167-185`) passes today because the resolver is
`refusing_all`. That one start is refused at bind after B3 (Q18).

Two rules `serve_resolver` enforces at start (`factory.rs:180-200`) also hold at a reconcile: under shared-token auth
a second web bot is `Refused` by name, and so is a web bot when the serve token is unset. The resolver is swapped
only when the new one could be made. An open window of a removed bot gets no more replies, and its
next message is refused because the hub has no queue.

### 3c. The watcher widens

The watch also watches, recursively, `bots/` and the library folders `[library]` names, and waits for the files to
settle (`SETTLE`, 300 ms, as now). A change there, or a change to `config.toml` or `.env`, sends one reconcile.

The evolution pass's files are ignored by their configured paths, wherever they are, so a pass never rebuilds its
own bot (hazard 2). By default they are `learned.<id>.toml` and the ledger in the root (`bots.rs:455-476`), which the
root watch already skips because it looks only at `config.toml` and `.env`; a configured path under a watched folder
is skipped by name.

The line "anything else changed in config.toml waits for a restart" (`watch.rs:376`) is no longer true: a bot's
change is applied. It is replaced by one line per shared section that did change. The test that pins the old line
changes with it (Q14).

### 3d. The control plane in serve

- `ns-admin` (`crates/admin`, http_api layer, D7b) holds today's `app/src/admin` routes, page assets, file stores and
  the save lock. Its file writes run in `spawn_blocking` (cleanup finding F22).
- **The save lock (S8).** The handlers are synchronous today and run under a `std::sync::Mutex` guard
  (`mod.rs:568`). In `ns-admin` the guard is taken inside the `spawn_blocking` closure and released when the closure
  returns. `after_save` is awaited after that, with no lock held. Two saves can then reach `after_save` in either
  order; both are right, because a reconcile reads the files as they are.
- The test chat's engine needs `app`'s client plumbing. `ns-admin` defines one port, `TryChatEngines` (Q6), with
  `build(&self, bot, flow_set) -> Result<Engine, TryError>`. `app` implements it with today's `try_chat` building
  code. `ns-admin` depends on `nsengine` for the `Engine` type, not on `app`. (The review notes a narrower port, the
  model client only, would keep more in `ns-admin`. Decided at C1 by reading `try_chat.rs:215-241`; the wider port
  is what Q6 approved.)
- `ns_admin::serve(listener, root, token, hooks)` replaces `admin::run`. `hooks` is an `Arc<dyn ControlHooks>` (Q6):
  `after_save(&self, what: Saved) -> Applied`, `live(&self) -> LiveState`, and `secrets(&self) -> SecretsMode`.
  Under serve, `after_save` sends the reconcile and waits 5 s at most; a bot still draining comes back as
  `Restarting` and the page reads the rest from `live`. Under `ns-app admin`, a no-op says "saved; serve applies it
  when it runs". The watcher sees the same write a moment later; a diff of an unchanged state is empty, so the
  second trigger costs one diff.
- **Secrets under serve (S1).** Today a save sets the variable in the page's own process too (`secrets.rs:171`), and
  a name set that way then counts as exported, so later edits to `.env` are never read (`is_fixed`, `142-144`).
  Under serve (`SecretsMode::FileOnly`) a save writes the file and nothing else, and the page reads every value
  through `secrets::current`, the file as it is now. The standalone page keeps today's behaviour
  (`SecretsMode::FileAndProcess`): it is the only reader in its process.
- **What a rebuild reads from the environment.** A bot's own secrets (its WhatsApp and Telegram keys) are read
  through `current` at each rebuild, as the watch does today. The shared keys (`[llm]`, `[serve] auth`) keep their
  values from the start; a change to one is reported as "needs a restart". Both come through A5's one function.
- **Boot order in serve (S7).**
  1. Bind the control plane. The address is `[admin] listen` (new key, loopback only, no `allow_remote`); when
     `config.toml` does not parse, or has no such key, it is `127.0.0.1:7777`.
  2. Load the config and the bots.
  3. On success, the data plane as today, with the bots started through `Runtimes::apply`.
- **When the page's port is taken** (a standalone `ns-app admin` holds it): with a config that loads, serve says so
  by name and serves the bots without the page. With one that does not load, it exits 1 as today: there is nothing
  it could serve.
- **Which failures keep the page up, and which still exit.** The rule: a failure a save can fix keeps the page up
  (subject to Q4: only when started from a terminal, or with `--keep-up`); a failure of the shared runtime exits as
  today.
  - Page kept up: the `config.toml` parse (`main.rs:37-43`), `schema_profile` (50-56), the router depth (59-62) and
    `load_bots` (104-107).
  - `serve_shard`'s 16 exits, classified 9 Dec by reading each:

    | `serve.rs` line | What fails | Class |
    |---|---|---|
    | 62 | no bot is configured | page kept up |
    | 71 | the trace directory (`NS_TRACE`) | exits |
    | 89 | `[engine]` shard worker slots do not read | page kept up |
    | 96 | shared auth off loopback (`check_serve_address`) | page kept up |
    | 105 | the resolver: no serve token, or shared auth with several web bots | page kept up |
    | 117 | the store does not open | exits |
    | 132 | the inbox cannot be seeded from the seen file | exits |
    | 176, 197, 209 | a platform section does not check (WhatsApp, Telegram) | page kept up |
    | 233 | a `[datastore]` key is missing | page kept up |
    | 242 | the hub closed before a bot could start | exits |
    | 260, 276 | a listener does not bind | exits |
    | 298 | one bot does not build | that bot `Refused` (below) |
    | 321 | the inbox cannot be requeued | exits |

    While serve already runs, the same config failures keep everything as it is and show the error (hazard 6).
- **One bot that does not build at start (S7).** Today that stops serve (`serve.rs:298`). Under B4 it would not: the
  bot is `Refused` and the others run. That follows Q4's rule: from a terminal (or `--keep-up`) the others run and
  the page names the refused bot; unattended (or `--strict`) serve exits as today, so a supervisor sees it (Q17).
- `main.rs`: `ns-app admin` is dispatched before the config parse (S0).

### 3e. Who may open the page (Q3)

The page has to outlive one run now, so the per-run token goes. A persistent random token in `.env`
(`NS_ADMIN_TOKEN`, minted on first start if unset, never printed into a log), sent as the same bearer header
the page uses today. `ns-app admin-link` prints the link with the token in the fragment. A bearer header, not a cookie,
means a cross-site page cannot make the browser send it, so there is no CSRF to defend against. Removing the variable
and restarting rotates it. Still loopback only. This replaces the doc's password hash, cookie and CSRF tokens.

- **Where the randomness comes from (S9).** Today's `one_time_token` has no `/dev/urandom` on Windows and falls back
  to a hash of an address, the process id and the clock (`mod.rs:145-168`); its comment says that is good only for a
  token that lives as long as one process. A token that is kept needs the operating system's random source. That is
  the `getrandom` crate as a new direct dependency of `ns-admin` (Q16): version 0.4.3, already built into `ns-app`
  through `tempfile`, called as `getrandom::fill(&mut bytes)` (`getrandom-0.4.3/src/lib.rs:87`). A failure to read
  it is an error at start, never a fall back to the old hash. The standard library offers none, and calling Windows directly needs `unsafe`, which the rules forbid.
- **The standalone page uses the same token.** `ns-app admin` reads `NS_ADMIN_TOKEN` and mints it if unset, so one
  link works for both, and a page left open keeps working when serve takes over.

### 3f. Every way in through the inbox (Part D)

Today only the platforms store a message before it runs. Chat windows (`channel-http/src/chat.rs:193`),
`POST /v1/messages` (`messages.rs:71`) and TCP (`channel-tcp/src/listener.rs:356`) hand it straight to the bot's
queue in memory (64 deep). Part D sends them through the inbox too, so taking a message in and running it are apart
for every way in, as they already are for the platforms.

- **One conversation per session (M5).** A verified token gives the same session id, `{bot}/web/{sub}`, to a window,
  a request and a socket (`vocabulary.rs:116-118`). So a session's rows are one conversation whatever way they came
  in. A session row is stored with `platform` = `session` (one fixed word), `customer` = the session id, `business`
  = empty, and the way in (`web`, `http`, `tcp`) in its own column, `via`. The inbox already chains a conversation's
  rows by `(platform, bot, customer)` (`inbox.rs:116-129`), so its walk, its `claim` and its `replied` work on a
  session as they do on a WhatsApp customer, and a row from one way in is never overtaken by a turn from another.
- **Core (D1).** `InboxMessage` describes where a message came from with an enum instead of platform-only fields:

  ```rust
  pub enum InboxFrom {
      /// A platform customer: the session is worked out when the row is taken (today's rows).
      Platform { platform: String, customer: String, phone: Option<String>, business: String },
      /// A way in that already resolved the session at its hello.
      Session { via: Via, session: SessionId },
  }
  pub enum Via { Web, Http, Tcp }
  pub struct InboxMessage { pub bot: String, pub message_id: String, pub from: InboxFrom,
                            pub text: String, pub answer: Option<chat::Answer>, pub at: u64 }
  ```

  `answer` carries a press or a form (chat-elements plan), which a window sends and `InboxMessage` cannot hold today.
  **`Inbox::replied` keeps its signature** (`platform, bot, customer, session, text, sent`): for a session row the
  hub passes `session`, the bot and the session id. So the test double's check at `wire.rs:698` is not touched, and
  the first of the review's two assertion changes is not needed (S5).
- **Store (D2).** The `inbox` table gains `via TEXT` and `answer TEXT` (JSON), added the way `phone` was
  (`ADD COLUMN` when missing; Q9, with `via` in place of the draft's `session`, which the conversation key made
  unnecessary). Existing rows read as `Platform`.
- **A press or a form matches its own turn (M6).** For an accepted answer the engine logs a label it composed as
  `UserSaid` (`run.rs:92-103`), not what was sent, and `typed` is empty for a press. The inbox matches a row to its
  turn by text (`inbox.rs:248-281`), so such a row would never match, never be marked done, and be given up after a
  restart. A row with an `answer` is matched on the turn's `Answered.answer` instead (`chat::Answer` is `PartialEq`).
  Tests: a press and a form are each marked done after their reply, and each is resent, not rerun, after a crash.
- **Message ids (M7).** The table's unique key is `(platform, message_id)`. A session row's id is
  `{session id}:h:{minted}` when the hub mints it (the receive time and a per-process counter) and
  `{session id}:c:{client id}` when `POST /v1/messages` sent one (Q11). The session id starts with the bot, so one
  client's id can never drop another client's message, and a client can never collide with a minted id.
- **A retried request (M7, Q19).** When a `POST` arrives with an id that is already stored: if its turn is still
  running, the request waits for the reply like the first one (both hold the session); if it has ended, the request
  gets the saved reply's text at once, as `200`. For that the port gains
  `Inbox::outcome(platform, message_id) -> Option<Outcome>` (`Waiting`, `Running`, `Answered { text }`,
  `GaveUp(GaveUp)`). The saved reply is text only: the log's `Replied` holds no elements.
- **Hub (D3).** `Hub::with_inbox(inbox)` and `Hub::take_in(bot, via, incoming)`. It first refuses a bot with no
  queue and a session over its cap (below), storing nothing. Then it stores the row and wakes that bot's session
  pump. A hub built without an inbox (the terminal, tests) hands over directly, as now. The session pump (one per
  bot, in `channel-hub`, started and stopped like a platform pump, with the same map rule as M3) reads that bot's
  session rows in order, claims each, and hands it to the bot's queue.
- **Who calls `replied` (S10).** The hub, from `BotChannel::send_reply` only, never from `send`: the "Said" lines
  (`run.rs:564`) use the same delivery but answer no row. It calls it for every reply when it has an inbox. A
  platform session has no row under `session`, so for it the call finds nothing and changes nothing; the platform's
  own call (`hooks.rs:350-365`) stays as it is. `Delivered` when a window took the reply, `Abandoned` when none did.
  In both cases the reply is in the log.
- **Channels (D4).** The three call sites change from `sender_for` plus `hand_over` to `take_in`. `POST
  /v1/messages` still waits for its reply up to `reply_timeout_ms`; a 504 now means the message is stored and will be
  answered.
- **Serve (D5).** The hub gets the store's inbox. Each `BotRuntime` (3b) starts and stops its session pump with its
  platform pumps, after the same per-bot requeue.
- **Missed replies (D6, Q12; changed after S10, Q20).** The draft had the window count the replies it had shown.
  That count is fragile: windows also show "Said" lines, several windows share a session, a resend repeats a reply.
  Instead the inbox already knows which replies nobody saw: the session rows given up as `ReplyNotDelivered`. When a
  window or socket attaches to a session, the ingress attaches first, then asks the inbox for those rows' saved
  replies (`Inbox::undelivered(platform, bot, customer)`), sends them in order before anything new, and marks each
  done. A reply sent live is marked `Delivered` and is never in that list. No hello field, no change to the `Hello`
  type or the `Channel` port, and old clients get their missed replies too. A missed reply is sent as text, without
  its buttons (the log's `Replied` holds text only). "Said" lines are not replayed. Checked 9 Dec: neither the
  server nor the example window (`channel-http/examples/web-chat.html`, which reconnects on close) reloads any
  history, so a replayed reply cannot appear twice.
- **The inbox stays bounded (S11).**
  - A cap of 32 unfinished rows (waiting or handed over) per session. Over it, `take_in` refuses: a window and a
    socket get an error frame that says the bot is busy, a request gets `429`. Today a window waits on a full
    queue instead; with the inbox between, the cap is what stops one client filling the disk (Q22).
  - The daily trim is started by the hub's session pumps as well as by `PlatformEndpoint::start` (`pump.rs:44-50`),
    so it runs when `[http]` is off. Two trims in one process are harmless.
  - The trim also deletes session rows that were given up and whose turn is on record (`ReplyNotDelivered`,
    `AlreadyActed`) once they are 7 days old: the log holds what the person wrote. Platform rows given up are kept
    as now, and so are session rows whose turn never ran.
  - Each message already adds its events to the conversation log, so the inbox row adds a fixed share to what a
    message costs on disk, not a new kind of growth.

## 4. Hazards

1. **Two engines on one session.** The new dispatcher starts only after the old one returned (3b). Test: a session
   with a turn in flight during a change gets its next turn from the new engine, after the first reply.
2. **Evolution rebuilding its own bot.** Its files are ignored by their configured paths (3c). Test: a write to the
   learned file triggers no reconcile, with the default path and with one under `bots/`.
3. **A long drain.** A turn can take up to `reply_timeout_ms` (120 s), and a stop also waits for an evolution pass
   that is running. Messages wait meanwhile and the page shows "restarting <bot>". The drain runs in that bot's own
   task (3b), so other bots and the page are not held up. A second change to the same bot waits for the first.
4. **Blocking file work on serve's workers.** Every `ns-settings` read and `ns-admin` write goes through
   `spawn_blocking`. The page is a few saves an hour, so this is a correctness rule, not a performance one.
5. **The page on the public listener.** Separate socket, its own loopback check (as `admin::run` has now), no
   `allow_remote`. Test: a non-loopback `[admin] listen` is refused at start by name.
6. **A broken save while serving.** The bots keep running as they are; the page shows the error. That is what the watch
   does today for WhatsApp ("Keep"). Only the boot, with nothing running yet, serves the page alone.
7. **An unattended start with a broken config staying "up".** A supervisor would see a live process and never restart
   it. Q4: exit unless started from a terminal, with flags to override. The same rule covers one bot that does not
   build at start (Q17).
8. **A removed bot's open windows.** Its sockets stay open until the client closes them; their messages are refused
   by `take_in` before anything is stored. Recorded, not changed.
9. **Re-adding a bot.** Its rows handed over before the removal are put back by the per-bot requeue before its new
   pumps start, and the new pumps read from the first row (M2, M3). Test: remove a bot while its pump is idle, re-add
   it, and a row handed over before the removal is answered; another bot's row in flight at that moment is answered
   once.
10. **A chat message answered twice.** A crash after the reply reached the window but before `replied` was written
    leaves the row queued; at the restart `claim` finds its turn in the log with a reply and gives `Resend`, so the
    same text goes again, once, to whoever holds the session, and no turn runs twice. Recorded, as for WhatsApp.
11. **Order within a session.** A session's messages can come from more than one way in (M5). They are one
    conversation in the inbox and go through one pump in row order, so they keep the order they were stored in.
    Test: two messages stored together, one from a window and one from a request, run in order.
12. **Latency.** A chat message now costs a store write, a wake and a claim before its turn: a few milliseconds
    against a turn of seconds. Measured in D5's test and reported, not assumed.
13. **The 24-hour limit** (`MAX_AGE_MS`) applies to session rows too: a window message stored before a long outage is
    given up after a day, as a platform message is. D5 and D6 ship together: without D6 a reply recovered after a
    crash would be only in the log.
14. **A rebuilt engine starts some counts again.** The `max_requests` count restarts with the new engine. A pass
    that ran between the build and the stop leaves the new engine's in-memory rules one pass behind until its own
    pass (`pass.rs:755`). Recorded, not changed.
15. **The pointer agent during a swap.** The new engine is built while the old one still runs, so a bot with
    `[pointer]` holds two connections for the length of a drain. Checked 9 Dec: the agent serves each connection in
    its own task and takes up to `max_connections`, 4 by default (`pointer/src/agent.rs:83`, `711-750`); past that it
    answers "too many connections" and the build is `Refused`, with the old engine still serving. Rate limits and
    the local override are shared by every connection, so a swap does not loosen them.

## 5. Steps

Each step is one commit on `one-process` with `node scripts/verify.mjs` green and a row in the progress table below.
Fast loop: `cargo check -p <crate>` and `cargo test -p <crate>` with `--target-dir` and `-j 8`. Moves are separate
commits from changes, so a reviewer can read the move as a move.

| Step | Crates | What |
|---|---|---|
| S0 | `app` (`main.rs`) | `ns-app admin` dispatched before the config parse, so a syntax error no longer locks it out (R2). Test: a temp folder with a broken `config.toml`; the admin dispatch is reached. Small, and useful on its own |
| A0 | `app` (`config.rs`) | The one `expect` outside tests (`config.rs:1313`, `LlmConfig::default`) goes, because `ns-settings` may not carry lint debt (`verify.mjs:21`). `Default` builds the struct from the same default functions the serde attributes name, `LlmConfig` gains `PartialEq`, and a new test pins `LlmConfig::default()` equal to the parse of an empty table, which is the drift the comment at `config.rs:1305` warns of. If a field has no default function to call, stop and ask |
| A1 | new `ns-settings`, `app` | Move `config.rs` (the config model and sections), as a move. The validators keep returning `Result<_, String>`, so the config tests that call `err.contains(...)` (`config.rs:2270`, `2385`, `2817`) compile unchanged (S5, Q15). `app` keeps its paths with `use nssettings::config` re-exports. `check-deps` gains the `ns-settings` rule (Q8): it may use the infrastructure crates, `ns-engine` and `ns-evolution` for their config types (`config.rs:612`, `1179`, `1873`); no library crate except `ns-admin` may depend on it |
| A2 | `ns-settings`, `app` | Move `bots.rs` (`BotConfig`, `load_bots`) and `flowlib.rs`, whole (section 7). `BotError` keeps its name and its variants and is re-exported at `crate::bots::BotError`, so `factory.rs:1961` holds; `SettingsError::Bot(BotError)` wraps it. The test at `bots.rs:1803` uses `crate::models::remote_encoder`, which stays in `app`: that one test stays in `app`. `datastore_of` moves with it under Q8 |
| A3 | `ns-settings`, `app` | Move `admin/schema.rs`, `admin/document.rs` and the format half of `admin/secrets.rs`. `try_chat::JEV_KEY_ENV` (`schema.rs:1228`) moves with the schema. The save rules `make_default`, `a_usable_name` and `to_bot_setting` are in `admin/mod.rs:712-1000` (`make_default` is a method on `Admin`), so they move at C1, not here |
| A4 | `ns-settings`, `app`, `ns-components-std` | Move the wanted-state decisions out of `factory.rs`: `whatsapp_wanted`, `telegram_wanted`, `platforms_on_reload` and their state types, returning plain data. New `normalise`, `bot_diff`, `needs_restart`, `BotId`; `PartialEq` on the config structs and on `HttpToolConfig` (M4). Tests: a set diffed against itself after `normalise` is empty, with `NS_MODEL` set; a persona, a flow file, a module and a model change each name their part and only their bot |
| A5a | `ns-settings`, `app` | `ns-settings` stops reading the environment: its four reads (`config.rs:668`, `792`, `872`, `1248`) take the values as arguments (S6) |
| A5b | `app` | `app` reads the environment in one function that returns the values; `factory` (11 sites), `secrets`, `models`, `cli` and `try_chat.rs:224` take them from it. Under serve it is also where "the shared keys keep their start values" lives (3d) |
| A5c | `clippy.toml`, `ns-datastore`, `pointer` | `disallowed-methods` for `std::env::var` and `var_os`. Allowed, each with a `shortcut:` comment, on `app`'s one function, pointer's two bins and `ns-datastore`'s one read (`datastore/src/config.rs:561`), which is out of this plan's reach |
| B1 | `engine` | `Dispatcher::run_until(stop)`. Tests: no message taken after the stop; turns in flight and mailbox messages finish; a successor dispatcher on the same channel gets the rest in order |
| B2 | `channel-hub`, `channel-http`, `memory-sqlite` | `Hub::close_queue`; `PlatformEndpoint::stop` and the pump-map rule (M3); `SqliteStore::requeue_inbox_for(bot)` (M2). Tests: a closed queue with a sender parked on it full drains, then reports `Closed` (S3); a stopped idle pump leaves the map and `start` spawns a new one that reads from the first row; a pump that ended on its own does not remove its successor's entry; `requeue_inbox_for` leaves another bot's handed-over row alone |
| B3 | `app` (`serve/auth.rs`) | The swappable resolver, loopback rule fixed at construction (S2). Tests: a token for a bot added after start is accepted; a removed bot's is refused; shared-token auth on a public address is refused at bind with no web bot; under shared auth a second web bot is refused at a reconcile and the first keeps working |
| B4a | `app` (`serve.rs`, new `serve/runtimes.rs`) | `BotRuntime`, `Runtimes`, the reconcile task as the one task in `run_all`'s set (M1); `serve_shard` starts its bots through "added" from an empty set. Behaviour as today except Q17. Tests: serve with every bot refused keeps running; a dispatcher that fails still stops serve with its status; the existing restart tests pass unchanged |
| B4b | `app` (`serve/runtimes.rs`) | Change and remove, one task per bot (S4). Tests (temp folder, deadlines, as W4): add a bot and it answers; change a persona and the next turn uses it; a failing build keeps the old engine; a change to one bot while another drains is applied at once; remove a bot and the messages in its queue are answered and later ones wait in the inbox; hazards 1 and 9 |
| B5 | `app` (`serve/watch.rs`) | Recursive watch of `bots/` and the library, the reconcile on any change, evolution's files ignored, one "needs a restart" line per changed shared section. Changes the assertion at `watch/tests.rs:452` (Q14). Tests: hazard 2; a persona file edit rebuilds only that bot |
| C1 | new `ns-admin`, `app` | Move `app/src/admin` (except the test chat's engine building) into `ns-admin` as a move. `TryChatEngines` is implemented in `app`. `ns-app admin` runs it as before |
| C1b | `ns-admin` | File writes into `spawn_blocking`, the save lock taken inside the closure (S8). Test: two saves at once both land |
| C2a | `ns-admin`, `app` | `[admin] listen` and its fallback, serve binds the control plane first, the page-only mode and which failures lead to it (the table in 3d; S7, Q4, Q17). Tests: a broken config at start serves the page; unattended, it exits; a taken port with a good config serves the bots |
| C2b | `ns-admin`, `app` | `ControlHooks` (`after_save`, `live`, `secrets`), `SecretsMode` (S1). Tests: a save under serve applies and returns `Applied`; a fixing save starts the bots; a key saved through the page under serve and then edited in `.env` reads as the edit |
| C3 | `ns-admin`, `app` | The persistent token from `getrandom` 0.4.3 (Q16) and `ns-app admin-link` (Q3), for serve and the standalone page. Tests: the token survives a restart; no token, a wrong one, and one in a cookie are refused |
| C4 | `ns-admin` (page), docs | The page shows "applied", "restarting" or "needs a restart: ...", and the live state. `connecting-clients.md`, `config.example.toml`, the ADR for the single-SQLite ceiling (Q5, the first file in `docs/decisions/`). Manual check (the owner's) |
| D1 | `core`, `memory-sqlite`, `channel-http` | `InboxFrom`, `Via`, `InboxMessage.answer`. `replied` unchanged. The WhatsApp and Telegram adapters build `InboxFrom::Platform`; behaviour unchanged. Until D2, `memory-sqlite` refuses a `Session` message with a `StoreError` (S12); nothing builds one before D3. Existing tests that build an `InboxMessage` change their setup to the new shape, with no assertion changed (Q10) |
| D2 | `core`, `memory-sqlite` | The `via` and `answer` columns (Q9); session rows keyed by session (M5); an answer row matched on `Answered.answer` (M6); `Inbox::outcome` and `Inbox::undelivered`; the session-row trim (S11). Tests: an inbox from before D2 opens and reads as before; a session row with an answer round-trips; a `tcp` row is not overtaken by a `web` row's turn on the same session; M6's press and form tests; a retried id is stored once and two sessions' equal client ids are both stored (M7) |
| D3 | `channel-hub` | `Hub::with_inbox`, `take_in` with its refusals and the cap, the session pump, `replied` from `send_reply` only (S10), the trim. Tests: a message taken in runs once and its row is done; with no window it is `Abandoned` and the reply is in the log; a "Said" line marks nothing; a hub with no inbox hands over as before; the 33rd unfinished message is refused and nothing is stored; hazard 11 |
| D4 | `channel-http`, `channel-tcp` | The three call sites use `take_in`; `POST /v1/messages` takes an optional `message_id` and answers a retry (Q11, Q19). Tests: a window, a request and a socket message are each stored before they run; a request retried with its id while running gets the one reply; retried after the end it gets the saved text at once |
| D5 | `app` (`serve.rs`, `serve/runtimes.rs`) | Serve builds the hub with the inbox; runtimes start and stop session pumps. Tests: a chat message taken before a crash is answered after the restart (the restart harness gains a session case beside its WhatsApp one); a message sent during a bot's engine swap is answered by the new engine; hazard 12's timing |
| D6 | `channel-http`, `channel-tcp` | Missed replies on attach (Q12, Q20): attach, then `undelivered`, then mark done. Lands with D5 (hazard 13). Tests: a window that attaches after a reply nobody saw gets it, once; a second window gets nothing; a reply delivered live while the window attaches arrives once |

About 45 new tests for Parts A-C and about 25 for Part D. **One existing assertion changes: `watch/tests.rs:452`, in
B5 (Q14).** No other assertion changes. Moves keep tests with their code, so A1-A3 and C1 move test modules and
change only their `use` lines; if any other assertion would have to change, the step stops and asks.

**New crates:** `ns-settings`, `ns-admin`. **New dependencies:** `getrandom` 0.4.3 as a direct dependency of `ns-admin`
(Q16). `toml`, `toml_edit`, `serde` and `notify` are already used, but `toml_edit` and `notify` are dependencies of
`app` only, not `[workspace.dependencies]`; A3 and C1 move them to the workspace table at the versions `app` has.

**New public items** (Q7, and Q21 for the ones this revision adds): everything moved into the two crates becomes
`pub` in them. From the draft: `BotDiff`, `ChangedPart`, `SharedPart`, `BotId`, `bot_diff`, `needs_restart`,
`SettingsError`, `TryChatEngines`, `ControlHooks`, `Saved`, `Applied`, `LiveState`, `ns_admin::serve`,
`Dispatcher::run_until`, `Hub::close_queue`, `InboxFrom`, the changed `InboxMessage`, `Hub::with_inbox`,
`Hub::take_in` and its error. Added by this revision: `normalise`, `TryError`,
`SecretsMode`, `PlatformEndpoint::stop`, `SqliteStore::requeue_inbox_for`, `Via`, `Inbox::outcome` and `Outcome`,
`Inbox::undelivered`, and `PartialEq` on `HttpToolConfig`. Dropped by it: the changed `Inbox::replied` and the
hello's shown-count.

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

- **Q9. The inbox table gains two columns** (`session`, `answer`; the revision makes them `via` and `answer`, Q21), added at open when missing, as `phone` was. No
  row is rewritten; old rows read as platform rows. **Recommended: yes.**
- **Q10. Existing tests that build an `InboxMessage`** change how they build it (the new `from` and `answer`
  fields), with no assertion changed. **Recommended: yes**; each such test is listed in D1's progress row.
- **Q11. `POST /v1/messages` may send a `message_id`**, so a retry is stored once. **Recommended: yes**, optional;
  without it the hub mints one and a retry is a second message.
- **Q12. Missed replies on reconnect (D6)** in this plan. **Recommended: yes**: without it, a crash-safe chat message
  is answered into the log where the person never sees it. It changes the hello of the chat window and the socket,
  both optional fields, so old clients keep working. (Shape changed by the revision: Q20.)
- **Q13. One enum for where a message came from** (`InboxFrom`) rather than optional fields on today's struct.
  **Recommended: the enum**: the rules ask for states as enums, and a platform row and a session row need different
  fields.

### Q14-Q22: the revision's decisions

Answered 9 Dec: every recommendation taken.

- **Q14. One existing test assertion changes, in B5.** `watch/tests.rs:452` checks that a reload's last line says
  "waits for a restart". After B5 a bot's change is applied, so the line "anything else changed in config.toml
  waits for a restart" would be false. **Recommended: yes**, change that one assertion to check for the new line
  (a changed shared section named, with "needs a restart"). Alternative: keep printing the old line after every
  reload so the assertion passes, which keeps a sentence that is no longer true.
- **Q15. The validators keep `Result<_, String>` in this plan.** The draft's A1 typed them as `SettingsError`. The
  config tests call `err.contains(...)` on those strings, so typing them means editing those assertion lines.
  **Recommended: move them as they are** and type them in a later plan that lists every line it edits. This leaves
  part of the cleanup plan's Phase 4 open; its row says so.
- **Q16. `getrandom` as a direct dependency of `ns-admin`**, for the kept page token (3e). Reason: a credential that
  outlives the process needs the operating system's random source, and today's Windows fallback is not one.
  It is already in `Cargo.lock` (0.2.17 and 0.4.3); the version and its API are checked at C3. **Recommended: yes.**
  With it: the standalone `ns-app admin` uses the same `NS_ADMIN_TOKEN`. **Recommended: yes.**
- **Q17. One bot that does not build at start.** Today serve exits. **Recommended: Q4's rule**: from a terminal the
  other bots run and the page names the refused one; unattended, serve exits as today. `--keep-up` and `--strict`
  override both. Alternative: always exit at start, and only a later change may leave a bot refused.
- **Q18. Shared-token auth is loopback-only even with no web bot** (3b, S2). A start with shared-token auth, no web
  bot and a public listen address is refused at bind; today it starts and refuses every login. **Recommended:
  yes**: otherwise adding a web bot later would put the shared token on a public socket.
- **Q19. A retried `POST /v1/messages` gets the reply** (3f): it waits with the first request while the turn runs,
  and gets the saved text at once after it ended. It adds `Inbox::outcome` to the port. **Recommended: yes.**
  Alternative: answer a retry `409` with no text, and no new port method.
- **Q20. Missed replies come from the inbox's row state, not a count in the hello** (3f). This changes the shape Q12
  approved: no hello field, old clients get missed replies too, a missed reply arrives as text without its
  buttons, and "Said" lines are not replayed. It adds `Inbox::undelivered` to the port. **Recommended: yes.**
  Alternative: the review's event id on every frame and in the hello, which changes the `Channel` port, the hub's
  `Outgoing`, the `Hello` type and both wire formats.
- **Q21. The public items this revision adds** (end of section 5), `PartialEq` on `HttpToolConfig` in
  `ns-components-std`, and the inbox columns being `via` and `answer` (Q9 approved `session` and `answer`).
  **Recommended: yes.**
- **Q22. The inbox's limits for session rows** (3f): at most 32 unfinished messages per session, refused past that
  (a busy frame, or `429`); session rows given up with their turn on record are deleted after 7 days.
  **Recommended: yes.** Both numbers are constants, as `KEEP_DONE_MS` is.

## 7. Checked after the revision, and what is still not verified

Checked 9 Dec by reading the code at `8507a77` (no build or test was run):

- **Which files a bot's build reads.** The persona, the modules and the named flow are all resolved into the config
  by `load_bots`; the build reads only the learned rules besides. So the diff needs no file list (3a).
- **Whether a reconnecting window reloads history.** It does not (3f), so D6's replay cannot double a reply.
- **The pointer agent and a second connection.** Accepted, up to 4 by default (hazard 15).
- **What the evolution pass writes.** Only `learned_path` and `ledger_path`, through `evolution/src/files.rs:14-43`
  and `ledger.rs:58`; its session digests go to the store. So ignoring those two configured paths is enough (3c).
- **`serve_shard`'s 16 exits.** Classified one by one (the table in 3d).
- **`allow_remote` and the loopback check (S2).** As the review says, and narrower: only `[http] listen` has the gap
  (3b).
- **How `flowlib.rs` splits.** It is 260 lines with one job, reading and writing flow folders. `bots.rs` uses
  `load` and `flow_dir`; `admin/` uses `list`, `versions`, `put`, `delete` and `switched_off`. The whole file moves
  to `ns-settings` at A2, which already holds the other file stores (`document`), rather than being split.
- **`getrandom`.** 0.4.3 is already a normal dependency of `ns-app` through `tempfile`; its call is `fill` (3e).
- **A0.** The `expect` is in `impl Default for LlmConfig` (`config.rs:1311-1315`); the way out is in the A0 row.
- **S0.** The admin dispatch does not use the parsed config, so it can move above the parse as it is.

Still not verified, each with the step that checks it:

- That `notify` 9.0.0's recursive watch on Windows reports edits under `bots/` reliably. B5, with a test; the
  non-recursive watch is what W4 tested.
- The narrower `TryChatEngines` port (the model client only). C1, by reading `try_chat.rs:215-241` and `326-332`;
  the wider port is what Q6 approved, so a narrower one is put to the owner first.
- Whether every default in `LlmConfig` has a function `Default` can call. A0.
- The A-step sizes: `config.rs` (3.1k lines), `bots.rs` (1.9k) and `admin/` (9.2k with the test chat) were counted,
  not rehearsed.
- How long a real drain takes with the production model: the owner's manual check at C4.
- `docs/architecture.html` was written from the code on 9 Dec and is not checked line by line against this plan.
- The line references of findings I did not open myself (M3's `pump.rs:192-197`, S10's `hooks.rs:350-365`, the NOTE
  section's couplings) are the review's.

**Progress**

| Step | State | Commit | Notes |
|---|---|---|---|
| Plan | drafted 9 Dec | `2f8e048` | |
| Owner's answers | done 9 Dec | | Q1-Q8: every recommendation taken |
| Part D drafted | done 9 Dec | `d40065f` | every way in through the inbox, added at the owner's word |
| Owner's answers, Part D | done 9 Dec | | Q9-Q13: every recommendation taken |
| Independent review | done 9 Dec | | Opus (Fable out of credits). Verdict: rework. 7 must-fix (M1 serve ends when the dispatchers do; M2 requeue covers every bot and comes after the pumps; M3 an idle pump never leaves the map; M4 `bot_diff` sees every bot changed; M5 inbox rows keyed by way in, not session; M6 presses and forms never match their turn; M7 client `message_id` collides), 12 should-fix, including S5: D1 and B5 change two existing assertions (`wire.rs:698`, `watch/tests.rs:452`), which needs the owner's yes. Spot-checked M1, M2, M5, M6, S1, S5 against the code: they hold. Full text: `2026-12-09-one-process-review.md`. |
| Revised to the review | done 9 Dec | `8507a77` | Every must-fix and should-fix taken in (section 0). `wire.rs:698` no longer changes. B4, C2 and A5 split; A0 and C1b added. |
| Owner's answers, the revision | done 9 Dec | | Q14-Q22: every recommendation taken |
| Open points checked | done 9 Dec | | Section 7: the diff needs no file list (flows are resolved by `load_bots`), no history reload, the pointer agent takes a second connection, the 16 exits classified, S2 narrowed to `[http] listen`, `flowlib.rs` moves whole, `getrandom` 0.4.3. Next: S0 |
| S0 | done 9 Dec | `640dfa0` | The admin dispatch is above the config parse. 2 tests in `app/tests/admin_dispatch.rs`. verify green, 1854 tests |
| A0 | done 9 Dec | `c8619cb` | Every `[llm]` field is a plain `#[serde(default)]`, so `Default` is derived; `LlmConfig` and `RoleSection` gain `PartialEq`; 1 test pins it to the empty table. verify green, 1855 tests |
| A1 | done 9 Dec | `1ae007f` | `config.rs` moved as it is to `crates/settings`; `check-deps` has the `ns-settings` rule. Two functions made `pub`; two tests' path to `config.example.toml` is one folder deeper, no assertion changed. 1855 tests |
| A2 | done 9 Dec | `be7ade5` | `bots.rs` and `flowlib.rs` moved whole; `DEFAULT_BOT` and `SettingsError` in `ns-settings`. The one `remote_encoder` test is in `app/src/bots_tests.rs`. 1855 tests |
| A3 | done 9 Dec | `16200f4` | `schema.rs` and `document.rs` moved whole; `ns-settings::secrets` holds the `.env` format (constants, types, `read`, `write`), everything that touches the process environment stays in `app`. 1855 tests |
| A4 | done 9 Dec | `cba359b` | `ns-settings::wanted` (the moved decisions, error text unchanged through `StartupError::Settings`) and `ns-settings::diff`. Judgement calls: `needs_restart` names `[serve]`, `[auth]`, `[http]` (but not its two live keys), `[store]`, the `[llm]` provider, base URL and key variable, `[engine] shard_worker_slots`, the two `[memory]` activation knobs, `[recall]`, `[models]`; `groups` counts as a bot change; the config structs also gained `Clone`; `BotDiff::is_empty` added. 12 new tests, 1867 in all |
| A5a | done 9 Dec | `5a20a88` | The four reads take `lookup: &dyn Fn(&str) -> Option<String>`; two tests got the argument and a local `env` closure, expected values untouched |
| A5b | done 9 Dec | `ea3b51b` | `app/src/env.rs`, `fn read`, is the one reader. The "shared keys keep their start values" state is not built yet; it needs B4 and C2b |
| A5c | done 9 Dec | `e1840fa` | `clippy.toml` `disallowed-methods`; allowed on `env.rs`, the two pointer bins, `ns-datastore`'s one read and test modules. `vars`/`vars_os` are not covered |
| B1 | done 9 Dec | `e8baa67` | `run_until<S: Future<Output = ()>>(self, stop)`; `run` is `run_until(pending())`. A successor may start only after `run_until` returned (documented, not enforced). 5 tests in `engine/tests/dispatch_stop.rs` |
| B2 | done 9 Dec | `69afdc5` | `Hub::close_queue`, `PlatformEndpoint::stop` (does not wait for the pump; a stopped pump can never feed a reopened queue), every pump exit clears only its own map entry, `requeue_inbox_for` over all platforms of a bot. 8 tests |
| B3 | done 9 Dec | `5d1576d` | `serve::auth::ServeAuth` over `ArcSwap`. Not in the plan: a swap that would change `[serve] auth` is refused (`AuthModeChanged`). Under shared auth with no web bot `describe()` now says "shared token (loopback only)". 7 tests |
| D1 | done 9 Dec | `2d5a47d` | Built early, in parallel with B3 (library crates only). `answer` is `Option<nscore::chat::Answer>`. **One assertion expression was rewritten because the field moved:** `inbox.rs`, `an_inbox_from_before_gains_the_phone_column`, `rows[0].message.phone` is now `phone(&rows[0].message)`; it checks the same value. For the owner to confirm. 1888 tests in all |
| B4a | done 9 Dec | `80bb712` | `serve/runtimes.rs`. Queues still open before the binds and are handed to `start`. Flags `--keep-up`/`--strict` (both: exit 2). A panicking dispatcher task now reads "`<bot>`: channel: its dispatcher task ended". 7 tests |
| B4b | done 9 Dec | `1ccd02e` | `Reconciler::reconcile(wanted, patience)` gives each bot `Unchanged/Applied/Restarting/Refused/Stopped`. Test seam `Runtimes::with_build`. **To know:** removing the first-listed bot rebuilds the next one, because the first bot runs the shared store upkeep (`evolution.store_wide`). A dispatcher failing during a change drain is covered through the removal drain only. 9 tests |
| D2 | done 9 Dec | `891eed6` | In parallel with B4a. `SESSION_PLATFORM`, `Outcome`, `Inbox::outcome`, `Inbox::undelivered`; `settle` also marks a missed reply seen. D1's test of the temporary refusal was deleted with the refusal. 18 tests |
| D3 | done 9 Dec | `436d290` | In parallel with B4b. `take_in(bot, via, incoming, client_id)`; new port method `Inbox::unfinished` for the cap. **Shortcut:** the cap is a count then a store, so callers at the same instant can pass 32 by their number. 14 tests, 1935 in all |
| B5 | done 9 Dec | `4da8c05` | `notify`'s recursive watch works on Windows (20 runs); a folder's own modify event is ignored. The watch now always runs, not only with `[http]`. A bot added with WhatsApp numbers is routed without a restart. The one assertion of Q14 changed, no other. 6 tests |
| D4 | done 9 Dec | `b4ceb6d` | A refusal is a frame `{"session","code","error"}` (429 busy, 500 not stored) to that window or socket only. A retry of a given-up message is `409`. The window and socket carry no client id. 10 tests |
| D5 | done 9 Dec | `eb7740e` | The start-up line about requeued messages now begins `inbox:` (it counts session rows too). Hazard 12 measured: the inbox adds a median of 6-11 ms on this PC, not "a few". 5 tests |
| D6 | done 9 Dec | `929c7f7` | The attach, read, mark sequence lives in the hub (`SinkHandle::missed_replies`, `replayed`), because it could not be made race-free in the channel crates. `POST /v1/messages` does not replay. 8 tests, 1964 in all. Parts A, B and D are done; C1-C4 are left |
| C1 | done 9 Dec | `b751ca6` | `crates/admin` (`ns-admin`). `TryChatEngines::build(TryChat) -> TryEngine` plus `classifier()`; the narrower port (a model and a classifier only) would work and was not taken, for the owner to decide. `a_usable_name`, `to_bot_setting`, `to_setting` are in `nssettings::save`; `make_default` stays with the page. `fact_scope` moved to `nssettings::bots`. `run` returns `io::Error`. 1964 tests, none added |
| C1b | done 9 Dec | `7ad1649` | Every save and the flow routes run in `spawn_blocking` with the lock inside. Flow save and delete now take the save lock too (two saves of one version: one 200, the rest 409). The test chat's reads are left on async code. 2 tests |
| Fix | done 9 Dec | `e0733c6` | Found by the conversations review: `{session}:c:{client}` could collide across two customers when a `sub` held `:c:`. The id is now escaped when a part holds `:` or `%` (plain ids unchanged); a `message_id` that is empty, over 128 bytes or has a control character is a 400. The retry path still does not check the row's session; that needs a port change. 6 tests |
| C2a | done 9 Dec | `2d831e5` | `[admin] listen` is read from the raw TOML on its own, so a fault elsewhere does not move the page. `nsadmin::bind` then `Bound::serve`. A bad `[admin] listen` with a good config is treated as a taken port. 11 tests |
| C2b | done 9 Dec | `318d11b` | `serve::start` holds the checks `main.rs` ran; `serve::run` retries the start after a save in page-only mode. A save asks the watch task for a pass (one path); a refused change is not rebuilt by the watch's own pass. `env::SharedKeys` reports a changed shared key as needing a restart. A hand edit in page-only mode does not start the bots. `GET /api/live`. 7 tests |
| C3 | done 9 Dec | `36da57f` | Hex, 32 bytes. The page refuses to set or remove its own token. `ns-app admin` with no address now uses `[admin] listen`. `ns-identity` is no longer a dependency of `ns-admin`. 17 tests |
| C4 | done 9 Dec | `4f2ccef` | The link with its token is printed only when standard output is a terminal; two of today's tests now take the token from `admin-link` or `.env`. The live area shows bots and sections waiting for a restart only: platform state, the Telegram webhook and the inbox backlog (section 1) are **not built**. `docs/decisions/0001-one-sqlite-store.md`. 3 tests, 2010 in all. Smoke run of the binary: page, token, `/api/live` and a live persona change work. **Left: the owner's manual check (the list is in C4's commit report, kept in this row's step notes below)** |

**The owner's manual check (C4).** 1. `ns-app serve` in a terminal prints the link with `#token=`; redirected to a
file it prints the address only; `ns-app admin-link` prints the link. 2. The top bar reads "N running"; a click lists
each bot. 3. Change a persona and save: "Saved and applied." 4. Change `[serve] listen` and save: "Needs a restart:
[serve]." 5. Name a missing module for a bot in `config.toml`: "1 refused", with the error and "the old version keeps
serving". 6. Save a flow, make one the default, delete a version: each says what was applied. 7. Break `config.toml`
(`provider = 5`), run `ns-app serve --keep-up`: "bots not started"; fix it on the page and the bots start. 8. `ns-app
admin` alone: "settings only". 9. A wrong token is refused; removing `NS_ADMIN_TOKEN` and restarting makes a new one.
10. Stop serve with the page open: "no answer" within 5 s. And the drain time with the production model (section 7).
