# Review: docs/plans/2026-12-09-one-process.md

**Verdict: rework.** Part D does not meet its goal for button presses, forms, or a session reached by more than one way in. Part B's lifecycle has three ways to lose or repeat messages. Parts A and C need changes only.

## MUST-FIX

**M1. B4/C2: the process ends when the dispatchers end.**
- `run_all` (serve.rs:501-512) returns `Ok` when its JoinSet is empty. serve then drops both listeners and exits (serve.rs:346-354).
- Three cases empty the set: a boot "from an empty set" (B4), C2's page-only mode, and a one-bot change between the old dispatcher returning and the new one being spawned.
- Fix: the plan must say who keeps the process alive (the reconcile task, or the hub's ingresses). A planned stop must not end serve. A dispatcher that ends with `Err` must still end serve, as the existing test pins (serve.rs:607-651).

**M2. B4 "Added: requeue its inbox rows": the requeue covers every bot, and comes too late.**
- `requeue_inbox` updates every `queued` row of every bot (inbox.rs:148, 460-464).
- Failure: another bot has a row in flight, and the requeue moves it back to `waiting`. Its pump never reads it again, because the pump only reads rows with an id above `last` (pump.rs:142). `replied` only marks `queued` rows (inbox.rs:128-130), so the row is never marked done. At the next restart, `claim` finds the turn and returns `Resend`, and the customer gets the reply twice.
- The plan also starts the pumps before the requeue, so even the bot's own requeued rows sit below `last`.
- Fix: add `requeue_inbox_for(bot)` and call it before that bot's pumps start, as `start_pumps` does today (serve.rs:425-428).

**M3. B2: an idle pump never leaves the pump map.**
- With no rows, a pump rests with no deadline (pump.rs:152-156). It returns only when it holds a row and finds no queue (161-170), or when `hand_over` fails (192-197). The second exit is not covered by B2 either.
- Failure: a removed bot's idle pump stays in the map, still holding its `last`. On re-add, `start` skips the bot (pump.rs:53), and rows below `last` are never read.
- Fix: an explicit per-bot pump stop that removes the map entry, wakes the pump, and is guarded by `Arc::ptr_eq` against a re-add racing it.
- Test: remove a bot while its pump is idle, re-add it, and a row handed over before the removal is answered.

**M4. A4/B4: `bot_diff` will call every bot changed.**
- serve applies `NS_PROVIDER`/`NS_MODEL` to the running set (serve.rs:64-76). A freshly loaded wanted set does not have them, so every reconcile rebuilds every bot. Apply the same overrides (and `check_trace_dir`) before diffing.
- The diff also needs equality, and none exists. `BotConfig` has no derives (bots.rs:64). `AppConfig` derives only `Debug, Deserialize, Default` (config.rs:1). `HttpToolConfig` has no `PartialEq` (components-std/src/http_tool.rs:8).
- Fix: name the crates A4 touches (`ns-components-std`), or compare a normalised form.

**M5. D2: rows are keyed by the way in, but the session is not.**
- A verified token gives `{bot}/web/{sub}` to TCP, WebSocket and POST alike (vocabulary.rs:116-118, resolvers.rs:19, messages.rs:45-50).
- D2 stores `platform` = web/http/tcp with `customer` = subject. The inbox then chains a conversation's rows by (platform, bot, customer) (inbox.rs:116,123,129) but reads the turns from the whole session's log.
- Failure: after a crash, a `tcp` row's walk sees a turn from a `web` row's message and gives it up as `Overtaken` (inbox.rs:615). The message is lost.
- The hub also cannot name the `InboxFrom` when it calls `replied`, because it knows only the session. Hazard 11's premise, "one way in", is false.
- Fix: one conversation per session (key = the session id). Keep the way in as a separate column.

**M6. D2/D3: presses and forms never match their turn.**
- For an accepted answer, the engine logs its own composed label as `UserSaid` (run.rs:92-103), for example "Order number: ZR-1001, Email: …" (elements.rs:83-86). `typed` is `None` for a press (run.rs:79-81).
- The inbox matches the row's text against `UserSaid`/`typed` (inbox.rs:248-281).
- Failure: `replied` never marks the row done, so the walk's base never moves past it, and each later claim or `replied` on that session reads more of the log. At restart the row is given up as `Overtaken`.
- Fix: when a row has an `answer`, match on the turn's `Answered.answer`. Test it with a form.

**M7. Q11: a client `message_id` collides across clients.**
- Uniqueness is `(platform, message_id)` (inbox.rs:80, 97). Client A's id "1" silently drops client B's message.
- Fix: namespace the id by bot and session. Also define what a deduplicated retry returns. Today it would wait the full `reply_timeout` and then give a 504.

## SHOULD-FIX

**S1. 3d/C1-C2: secrets saved through the page inside serve.**
- `secrets::set` calls `std::env::set_var` (secrets.rs:171) for any name (mod.rs:804-816). `is_fixed` means "in the environment but not loaded from the file" (142-144), so from then on `current` returns the environment's value (133-136). `remove` edits only the file (177-182).
- Failure: under serve, a key first saved through the page counts as exported. Removing it, or editing `.env` by hand, is never seen again.
- Fix: under serve, write the file only, and read every value through `current`.

**S2. B3: the swapped resolver can lift the loopback rule.**
- The listeners check `loopback_only()` once, at bind (server.rs:178, listener.rs:185). `check_serve_address` checks only `[serve] listen` (factory.rs:820-837). With no web bot at start, the resolver is `refusing_all`, which is not loopback-only (factory.rs:187-189).
- Failure: with all of shared auth, a public `[http] listen`, and `allow_remote` set, adding a web bot later swaps `SharedTokenResolver` (resolvers.rs:78) onto a public socket.
- Fix: the wrapper's `loopback_only()` and `describe()` are fixed at construction from `[serve] auth`. `describe` returns `&str`, so it cannot borrow through a lock anyway.

**S3. B2/3b Removed: messages lost on removal.**
- "Stop the dispatcher, then close the queue" drops whatever is in the 64-deep queue.
- "Closed once drained" is false while any sender clone lives. A reader or pump parked in `hand_over` on a full queue holds one (hub.rs:140-155, chat.rs:188-193), and nobody drains the queue after the stop.
- Fix: for a removal, close the queue first and let the dispatcher run to `Closed`; no stop signal is needed. B2's test should include a sender blocked on a full queue.

**S4. Hazard 3: one reconcile task serialises every drain.**
- One bot's drain of up to 120 s holds up every other bot's apply and the page's 5 s `after_save`.
- The stop also waits for an evolution pass, which runs inline in the loop (dispatch.rs:313, 444-456).
- Fix: run drains as per-bot tasks, give `Applied` a "restarting" state, and add the pass to hazard 3.

**S5. Steps that change existing assertions; the plan says none do.**
- `wire.rs:698` `assert_eq!(platform, "whatsapp")` must be rewritten in D1.
- `watch/tests.rs:452` pins "waits for a restart", which B5 makes untrue.
- `factory.rs:1961` `assert!(matches!(err, crate::bots::BotError::WhatsAppWithoutNumber))` survives A2 only if `BotError` keeps that name and variant.
- The config tests call `err.contains(...)` on `String` errors (e.g. config.rs:2270, 2385, 2817). A1 must say how they still compile under `SettingsError`: keep `String` for the move and type the errors in a later step.
- Ask the owner about the first two before D1 and B5.

**S6. A5 is under-scoped.**
- `std::env::var` is also read in config.rs:668, 792, 872 and 1248, which move to ns-settings in A1. It is read in production code in `ns-datastore` (datastore/src/config.rs:561), and in factory (11 sites), secrets, models, cli and try_chat.rs:224.
- A root `disallowed-methods` rule with only the plan's exceptions fails clippy on ns-settings and ns-datastore. Re-scope A5, or split it.

**S7. C2 boot.**
- `[admin] listen` lives in the file that may not parse. Say that serve falls back to `127.0.0.1:7777`, and what happens when a standalone `ns-app admin` already holds the port.
- Before dispatch, `main.rs` exits on: the parse (37-43), `schema_profile` (50-56), router depth (59-62) and `load_bots` (104-107). Inside `serve_shard` there are about 14 more `.exit()` calls (serve.rs:62-321). The plan covers only the parse. List which failures become page-only and which still exit.
- Under B4, one bot that fails to build at boot no longer stops serve (serve.rs:298). State that this changes today's behaviour.

**S8. C1/C2: the save lock and `.await`.**
- The route handlers are synchronous (mod.rs:233-239) and run under a std `MutexGuard` (568).
- Choose one: take the guard inside the `spawn_blocking` closure, or drop it before awaiting `after_save`.

**S9. C3 token.**
- On Windows, `one_time_token` falls back to hashing a pointer, the pid and the time (mod.rs:145-168). Its own comment says it is good only for a token "that lives as long as one process".
- A persistent credential needs the OS's random source. `getrandom` is already in Cargo.lock, but taking it as a direct dependency needs the owner's yes.
- Also say whether a standalone `ns-app admin` uses `NS_ADMIN_TOKEN`.

**S10. D3/D6 reply bookkeeping.**
- Who calls `replied`:
  - The hub must call it only for `send_reply`. `send` (the "Said" lines, run.rs:564) uses the same delivery path (bot.rs:65-70).
  - It must also skip platform sessions, which already call `replied` themselves (hooks.rs:350-365).
- Counting shown replies is fragile:
  - Windows also show `Said` lines.
  - Several windows share one session, each with its own count.
  - A `Resend` repeats a reply.
  - A reply can be lost or doubled between `attach` and reading the log.
- Fix: send the event id with each reply frame, have the hello carry the last id seen, attach before replaying, and drop duplicates by id.
- Name the port channel-http and channel-tcp read the log through. It is not in the list of new public items.

**S11. D: the inbox grows without bound.**
- Trim is spawned only from `PlatformEndpoint::start` (pump.rs:44-50). With `[http]` off no endpoint exists (serve.rs:181, 206), so no trim runs.
- `TRIM` deletes only `done` rows (inbox.rs:146). Every window closed mid-turn, and every POST that got a 504, ends as `gave_up` (`ReplyNotDelivered`) and is kept forever.
- With D, a window no longer waits on a full queue, so one client can fill the disk.
- Fix: a session-row trim, a final state for session rows that trim covers, and a cap per session. Also, `take_in` should refuse a bot with no queue before storing anything.

**S12. Step size.**
- B4 (runtimes, reconcile, the serve rewrite, 5 tests) and C2 are each too big for one commit. Split B4 into "start goes through `apply`" and "change/remove". Split C2 into "control plane first" and "hooks".
- D1 must say what memory-sqlite does with an `InboxFrom::Session` row before D2.

## NOTE

- **Section 2:**
  - "13 uses of `AppConfig`" counts schema.rs alone; admin/ has about 64.
  - `make_default`, `a_usable_name` and `to_bot_setting` are in admin/mod.rs (712-1000), not in the files A3 moves. `make_default` is a method on `Admin`.
  - `toml_edit` and `notify` are dependencies of app only (app/Cargo.toml), not `[workspace.dependencies]`.
  - Hazard 2: the default learned and ledger files are `learned.<id>.toml` in the root (bots.rs:455-476), not under `bots/`.
  - The cleanup plan (line 81) puts `document` and `flowlib` in ns-admin; this plan puts them in ns-settings. Update that row.
  - The other references checked out (main.rs:37/69, mod.rs:103/886, secrets.rs:197, queues.rs:38, dispatch.rs:287, pump.rs:161-170, chat.rs:193, messages.rs:71, listener.rs:356, vocabulary.rs:105).
- **Move couplings:**
  - schema.rs:1228 uses `try_chat::JEV_KEY_ENV`.
  - The test at bots.rs:1803 uses `crate::models::remote_encoder`, which stays in app.
  - config.rs:1313 has an `expect` outside tests, and ns-settings cannot carry lint debt (verify.mjs:21).
  - ns-settings also depends on ns-engine and ns-evolution (config.rs:612, 1179, 1873). check-deps can express "only ns-app and ns-admin": add a rule that forbids `ns-settings` in every library crate except ns-admin.
- **B, checked and fine:**
  - `BotChannel::recv` (a tokio lock, then an mpsc `recv`) is cancel-safe.
  - `ShardSlots` is cloned into each dispatcher.
  - `ensure_reply_path` sinks are keyed by session, so they survive a swap. A removed bot's sinks linger until the hourly sweep.
  - Document that `run_until` needs a cancel-safe channel (dispatch.rs:289-293).
  - A rebuild resets the `max_requests` count.
  - A pass that ran between the build and the stop leaves the new engine's in-memory rules stale until its own pass (pass.rs:755, 1207).
- **TryChatEngines:** a narrower port, the model client only, would keep `engine_for` in ns-admin. try_chat's only ties to app are `client_for`, `env_override`, `fact_scope`, `DEFAULT_BOT`, `flowlib` and `apply_bot_model` (try_chat.rs:215-241, 326-332). `TryError` is missing from the list of new public items.
- **Layering:** channel-hub using the `Inbox` port from ns-core is allowed by check-deps.
- **24 h for windows:** acceptable only if D6 ships in the same release as D5. Otherwise a recovered reply goes only into the log.

## Could not verify

- Whether the pointer agent accepts a second connection while the old engine holds one; the new engine is built first.
- `notify` 9's recursive watch on Windows.
- Whether the evolution pass writes anything under `bots/`.
- `docs/architecture.html`.
- I ran no build or test.
