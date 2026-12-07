# WhatsApp customers kept by their number, nothing they send lost, and WhatsApp changes without a restart

State: **Drafted 7 Dec; revised twice the same day to the owner's answers (section 0). Not reviewed, not
approved.** Asked for by the owner on 7 Dec, after the S5 review fix that lets serve start with WhatsApp
unfinished. Base: branch `s5-owner-answers` at `0e2291e`. Line numbers are on that HEAD. Build after S5 is merged.
Read-only research: nothing was compiled or run for this spec.

Packages: `ns-app`, `crates/channel-http`, `crates/memory-sqlite`. **Several steps change public items of library
crates** (section 6, Q5).

Three parts, built in this order:
- **Part A (D1, D2): nothing a customer sends is lost.** This fixes a loss that exists today.
- **Part B (W0, W0b): customers by their phone number, old customers kept.**
- **Part C (W1-W5): WhatsApp changes without a restart.**

## 0. The owner's answers so far (7 Dec)

- **"spec it"** (live WhatsApp changes): Part C.
- **"i dont mind new dependency, i would rather check them on demand".** Serve does not poll on a timer: the
  operating system tells it when a file in the folder changes (`notify`, W4). Polling would have cost two file
  metadata reads every 2 seconds, which is not measurable, but it lags and does work for nothing. Q1 asks whether
  "on demand" should instead mean an explicit "apply" from the page.
- **"i want to keep whatsapp customers in the db, saved by their phone number".** A WhatsApp customer's session
  id becomes `<bot>/whatsapp/<their number>` (W0). This reverses a rule kept since the runtime plan: "a phone
  number never becomes a session id". Section 4 lists what that means.
- **"i dont want to lose customer data after restart, they have to be there at all times, survive crashes
  etc".** Three consequences:
  - Customers stored under the old hashed ids are moved to their number, not left behind (W0b).
  - A message serve has told Meta it received is in the database before it says so (D2).
  - The database's crash safety is pinned rather than left to a library default (D1).

## 1. Where customer data can be lost today (research, 7 Dec)

1. **Stored data survives crashes.** `SqliteStore::open` (`crates/memory-sqlite/src/lib.rs:373`) sets
   `journal_mode = WAL`. `synchronous` is left at SQLite's default, `FULL`, under which a committed write
   survives a process crash and a power cut. Nothing pins it, so a change of build flags or library version could
   weaken it silently. D1 pins it.
2. **A WhatsApp message can be lost after it is accepted.** `hooks::delivery`
   (`crates/channel-http/src/hooks.rs:191`) answers Meta `200` once the message is in the bot's **in-memory**
   queue. The engine writes it to the database only when the turn starts (`EventKind::UserSaid`). Two ways it is
   lost:
   - **A crash, a kill or a restart in between.** Meta has its 200 and never sends the message again. The
     customer's message is gone, with no reply.
   - **A full queue.** `seen.first_time` (`:214`) marks the message id as seen *before* it is queued. If the queue
     does not take it within 2 seconds, serve answers `503`, which asks Meta to retry. The retry is then thrown
     away as already seen, so the message is lost. The comment at `:236` assumed the opposite.
3. **A reply can be lost after it is written.** A reply is recorded in the session log, then sent from memory
   (`send_replies`). A crash between the two leaves the reply stored but never sent. Q6.
4. **Old customers would be orphaned by W0.** Every WhatsApp customer so far is stored under
   `HMAC(salt, number)`. Switching to the number without moving them would leave their conversations and facts
   under an id nothing reads. W0b moves them.
5. **The web and the socket** have a live connection. A client that loses it sees the connection drop and
   resends. Out of scope here.

## 2. What changes for the admin

- **Crash or restart at any moment:** every message serve accepted from WhatsApp is answered after the restart,
  in order. Nothing the customer wrote is lost. In the rare case of a crash in the instant after the turn began,
  one message may be answered twice (D2).
- **Customers by number:** `ns-app dump sales/whatsapp/420777123456` shows that customer's conversation with
  sales. Their facts are kept under `whatsapp/420777123456`, shared by every bot as since S4d. A customer from
  before the change is moved to their number the first time they write again: conversations, facts, summaries
  and flow state.
- **Live WhatsApp changes:** serve is told by the OS when `config.toml` or `.env` changes, and applies the
  WhatsApp part without a restart:
  - **Open:** the account gets finished, and the webhook opens.
  - **Close:** a secret is removed, or the last number goes. The webhook closes, and the log says why.
  - **Re-route:** a number moves between bots that are already running, or is added to or taken off one.
  - **Refresh:** a rotated access token, app secret or verification token takes effect.

  Everything else (models, personas, flows, modules, `[serve]`, `[http] listen`, adding or removing a bot) still
  needs a restart, and the log says so once.

## 3. What it does not do (scope)

- **No new bots live.** A number listed under a bot that serve is not running is left out, and the log names it
  (Q4). Building an engine, a queue and a dispatcher at run time is the big version.
- **No `[http]` listener live.** With `[http] listen` empty at start there is nothing to put a webhook on.
- **No other key is refreshed live.** Only the three WhatsApp variables (W2).
- **Old customers who never write again are not moved.** The hash cannot be reversed, so a customer can only be
  matched when their number arrives. Their data stays where it is, readable with `ns-app dump`, as long as the old
  salt is kept (W0b).

## 4. Hazards this design is built around

### 4a. Nothing lost (Part A)

1. **Stored before it is acknowledged.** A message goes into a durable inbox in `ns.sqlite`, in one transaction,
   before Meta gets its 200. The inbox's unique `(bot, message_id)` *is* the deduplication, so "seen" and
   "stored" become one act. A failed write is a 503 with nothing marked, and Meta's retry is taken.
2. **At least once, not exactly once.** An inbox row is marked done after the turn has written `UserSaid`. A crash
   between those two writes replays the message after the restart, so it is answered twice. Making it exactly
   once needs `UserSaid` and the mark in one transaction inside the engine, a larger change to a library crate.
   Proposed: at least once. A duplicate answer is better than a lost message (Q6).
3. **Order.** Rows are replayed per session in the order Meta stamped them, before the listeners open, so a new
   message cannot overtake an old one.
4. **The inbox does not grow for ever.** Done rows are kept 7 days, the length of Meta's retry window, and serve
   decides redeliveries from the table. Then they are deleted. The conversation itself is in the session log,
   which is never trimmed by this.

### 4b. Customers by number (Part B)

1. **The number is now stored, and readable.** It is in the session ids and fact scopes in `ns.sqlite`. It also
   appears wherever a session id is printed: `ns-app dump`, `NS_TRACE` files, the one error line serve logs when a
   turn fails (`crates/engine/src/dispatch.rs:416`), and the evolution ledger's session references. The database
   already holds everything customers write, and a number can be personal data under GDPR. That makes
   `ns.sqlite` and the trace folder places to keep private, which they already should be (Q2).
2. **One format.** Meta's `wa_id` is digits only: country code, no `+`, no spaces. It is stored as Meta sends it,
   after one check that it is all digits and at most 20 long. Anything else is refused at the adapter.
3. **Moving old customers keeps their history whole.** An event's hash covers the event, not its session id
   (`crates/core/src/event.rs:354`), so changing `session_id` keeps every hash chain valid. The move is one
   transaction over every table keyed by session or scope: `events`, `artifacts`, `embeddings`,
   `session_digests` and `facts`. Summaries and flow state are events, so they move with them. A crash
   mid-move leaves the old ids, and the next message tries again.
4. **Never two histories.** A customer can be moved only while nothing is stored under their number yet. If both
   exist (possible only if the old salt was removed and later put back), nothing is merged and the log names both
   ids. Merging two hash chains is not something to do silently.
5. **The old salt becomes "the salt of customers from before".** It is read only to find their old ids. The Keys
   tab labels it so, and removing it is refused while any old-id session remains, the way a jwt signing key is
   (S5j).

### 4c. Live reload (Part C)

1. **Duplicate replies.** Each `PlatformEndpoint` keeps the reply path of every conversation it served in the last
   hour, as a hub sink (`hooks.rs:51`). The hub sends a session's replies to every sink attached to it, so a
   second WhatsApp endpoint would send every reply twice. **Serve has one WhatsApp endpoint for the whole process.
   A swap replaces the adapter inside it (W1), and closing takes it out of the routing map without dropping it.**
2. **Stale key values.** At start `secrets::load_into_environment` (`app/src/admin/secrets.rs:112`) copies `.env`
   into the environment, and an exported variable wins. Afterwards serve cannot tell them apart. **Serve remembers
   which names came from `.env`; a reload reads those, and names set nowhere, from `.env` fresh.** No `set_var`
   at run time: other threads read the environment.
3. **Half-written files.** A config that does not load, or that `load_bots` refuses, is not applied. Serve keeps
   what it has, logs once, and tries again at the next change.
4. **Watching a replaced file.** A save by rename replaces the file, so serve watches the **folder** and filters
   for the two names. Events come in bursts, so it reads 300 ms after the last one.
5. **A swap during a delivery.** The adapter is read once per request (`arc-swap`). A delivery during an
   app-secret rotation can fail its signature once. Meta retries it, and the retry meets the new secret. With
   Part A a refused delivery stores nothing, so nothing is lost.

## 5. Steps

Each step is one commit with `node scripts/verify.mjs` green, and a row in this plan.

### D1 (`crates/memory-sqlite`): the crash safety is pinned

- `SqliteStore::open` sets `synchronous = FULL` explicitly beside `journal_mode = WAL`, with a comment saying why:
  a committed write survives a power cut.
- Test: `a_store_opens_with_full_synchronous_writes`, reading both pragmas back.

### D2 (`crates/memory-sqlite`, `crates/channel-http`, `app`): an inbox before the 200

- **Store:** new table `inbox (bot, message_id, session, text, reply_to, at, received, done)` with
  `UNIQUE(bot, message_id)`. **New public items on `SqliteStore`:**
  - `receive(arrival) -> Received::{New, Again}`: one transaction;
  - `mark_done(bot, message_id)`;
  - `pending() -> Vec<..>`, in `at` order;
  - `trim_inbox(older_than)`.
- **`channel-http`:** a new public trait `Inbox` (`receive`, `mark_done`), passed to `bind_on`. This replaces
  `SeenIds` on the webhook path. `delivery` calls `receive` before anything is queued:
  - `Again` is skipped, as a seen id is today;
  - a failed write is a `503`;
  - `New` is queued. A queue that does not take it is still a `503`, and this time Meta's retry is taken,
    because `Again` is only returned for a row already queued (`received`). The row's queued state is set when
    the queue accepts it.

  `SeenIds` and `[http] seen_path` stay for a deployment with no store. Serve always has one, so serve uses the
  inbox.
- **`app` (serve):**
  - before the listeners open, `pending()` rows are handed to their bots' queues in order (hazard 4a.3);
  - the dispatcher marks a row done once the turn has written `UserSaid`, through a hook on the incoming message
    (the message carries its `(bot, message_id)`);
  - `trim_inbox(7 days)` runs in the store-wide upkeep (`evolution.store_wide`, S3).
- Tests:
  - `a_message_is_stored_before_the_platform_hears_200`: fail the store, and the answer is 503 with no row.
  - `a_retry_after_a_full_queue_is_taken` (finding 1.2).
  - `messages_accepted_before_a_crash_are_answered_after_the_restart`: receive 3, drop the process state, start
    again from the same file, and 3 turns run in order.
  - `a_redelivery_of_a_done_message_runs_nothing`.
  - `done_rows_older_than_the_retry_window_are_trimmed`.
- **Existing tests:** `SeenIds`' own tests are unchanged. Webhook tests in `wire.rs` that rely on the seen file
  are listed one by one in the progress row before any assertion changes.

### W0 (`crates/channel-http`, `app`): a WhatsApp customer's session is their number

- `whatsapp.rs` `session_for` (`:207`): `<bot>/whatsapp/<wa_id>`, after the check of 4b.2.
- `Account::session_salt` becomes `Account::previous_salt: Option<String>`, read only by W0b. **Public change.**
- `app`: `[whatsapp] session_salt_env` keeps its name and its meaning for the data already stored: "the salt
  customers from before are stored under". It is optional. A deployment with no old customers leaves it out. The
  schema label and the Keys tab say so.
- Docs: `connecting-clients.md` ("A phone number never becomes a session id", and the salt paragraph),
  `config.example.toml`'s `[whatsapp]`, and the module doc of `whatsapp.rs` (`:17`).
- Tests:
  - **Reversed, owner-approved (this request):** `a_customer_id_never_appears_in_the_session_id`
    (`whatsapp.rs:394`) becomes `a_customer_s_session_is_their_number`. It asserts `sales/whatsapp/<wa_id>`, the
    same subject on two bots' numbers, and a `wa_id` that is not digits refused.
  - Fixtures that set a salt keep it as the previous salt. Assertions comparing a hashed session id are listed in
    the progress row before they change.

### W0b (`crates/memory-sqlite`, `crates/channel-http`, `app`): old customers moved to their number

- `whatsapp.rs`: an `Arrival` gains `formerly: Option<SessionId>`, the old hashed id, when a previous salt is set.
  **Public field.**
- Store: **new public** `SqliteStore::adopt(formerly_subject, subject) -> Adopted::{Moved(n), Nothing, Both}`.
  - It works on the subject: `whatsapp/<hash>` → `whatsapp/<number>`, over every bot's sessions
    (`*/whatsapp/<hash>`) and the shared fact scope.
  - It runs in one transaction over every table keyed by session or scope. The list of tables is checked against
    the schema by a test, so a table added later cannot be forgotten.
- `app` (serve): before an arrival with `formerly` is received into the inbox, `adopt` runs. `Moved` logs one
  line naming the number of sessions moved. `Both` logs both ids and moves nothing (hazard 4b.4). `Nothing` is
  silent. An arrival whose customer was already moved finds `Nothing` at once, so the cost is one indexed lookup
  per message.
- `remove_secret` refuses the previous salt while any `*/whatsapp/<32 hex>` session remains (hazard 4b.5).
- Tests:
  - `an_old_customer_is_moved_to_their_number_on_their_next_message`: conversations on two bots, facts and the
    summary; the hash chain verifies after.
  - `a_move_interrupted_leaves_the_old_ids_and_is_tried_again`.
  - `a_customer_with_both_histories_is_not_merged`.
  - `every_table_keyed_by_session_is_moved` (the schema check).
  - `the_previous_salt_cannot_be_removed_while_old_customers_remain`.

### W1 (`crates/channel-http`): one endpoint that lives, an adapter and a routing map that swap

- `PlatformEndpoint.platform` becomes `ArcSwap<Arc<dyn Platform>>`. **New public:**
  `PlatformEndpoint::replace_platform(&self, platform: Arc<dyn Platform>)`. A different name is refused with
  `Err`. `accept`, `verification` and `send_replies` read the current adapter at each call.
- `Serve.platforms` (`server.rs:106`) becomes `ArcSwap<HashMap<..>>`. **New public:**
  `HttpChannel::set_platforms(&self, platforms: Vec<Arc<PlatformEndpoint>>)`.
- Tests (`wire.rs`):
  - `a_webhook_set_after_the_bind_takes_deliveries`;
  - `a_closed_webhook_still_answers_the_turns_it_took`;
  - `a_replaced_adapter_sends_the_next_reply_with_its_token`;
  - `a_redelivery_after_a_replacement_is_still_a_redelivery`;
  - `reopening_does_not_send_a_reply_twice`.

### W2 (`app`): key values that can be read again

- `secrets::load_into_environment` returns the names it set (`FromEnvFile`). New
  `secrets::current(dir, from_file, name)`: `.env`'s value now for those names and for names set nowhere, the
  exported value otherwise.
- `factory::whatsapp_account` and `shard_platforms` take a `lookup` instead of calling `std::env::var`.
- Tests: `a_value_from_the_env_file_is_read_again_after_it_changes`,
  `an_exported_value_beats_the_env_file_on_a_reload_too`, `a_removed_value_reads_as_unset`.

### W3 (`app`): what the files want, worked out without touching the running process

- New `factory::whatsapp_wanted(text, root, running, lookup) -> Result<Wanted, String>`:
  - `load_bots` must succeed;
  - `Open { platform, routes }` or `Closed { why }`;
  - `left_out`: numbers under bots not running;
  - `restart_for`: what else changed, compared as parsed TOML so comments do not count.
- `shard_platforms` is rewritten on top of it, so the start and the reload cannot disagree.
- Tests: open, close, re-route, refresh, `left_out`, `restart_for`, and a config that does not load.

### W4 (`app/src/serve.rs`): the watcher

- **New dependency: `notify`** (ReadDirectoryChangesW on Windows, inotify on Linux), checked by `cargo deny`.
  Serve watches the config folder and reads 300 ms after the last event naming `config.toml` or `.env`.
- It applies `whatsapp_wanted`:
  - open: create the one endpoint on first use, otherwise `replace_platform`;
  - closed: `set_platforms(vec![])`;
  - it logs what changed, `left_out` and `restart_for`, each only when different from the last time.
- A watch that cannot start is one line at start, and then WhatsApp changes need a restart. No `[http] listen`:
  no watcher.
- Tests (temp folder, deadline-based waits):
  - a verification token written to `.env` opens the handshake;
  - a removed app secret gives 404;
  - a moved number reaches the other bot's queue.

### W5 (the admin page and docs)

- Saves of WhatsApp fields and the three WhatsApp variables say "a running ns-app serve picks this up at once".
- `connecting-clients.md` gains the inbox (nothing accepted is lost), customers by number, the move of old
  customers, and the live reload with its limits. `config.example.toml`'s `[whatsapp]` likewise.
- Manual check, on a test Meta app:
  - verify the webhook while serve runs;
  - send a message and kill serve before it answers; restart, and the reply comes;
  - a customer from before the change writes, and their history is moved;
  - move the number to the other bot and write again.

## 6. Questions for the owner

- **Q1. What "on demand" means.** Proposed: **serve reacts to the OS's file-change events (W4)**, with no timer
  and nothing to press. Alternative: an explicit **"Apply to the running serve" button**. Serve then needs a
  loopback-only reload route behind a token, and nothing changes until you press it. That is safer if you edit
  the files by hand in several steps.
- **Q2. The number in log lines.** The database holds the full number. Proposed: the one error line keeps the
  whole session id, because an operator needs to know whose turn failed. Alternative: show only the last 3
  digits.
- **Q3. Live reload on by default?** Proposed: **yes, with no config key.**
- **Q4. A number for a bot serve is not running.** Proposed: **left out and logged**, the rest applied.
- **Q5. The library changes.** Needed by D2, W0, W0b and W1:
  - `memory-sqlite`: the inbox methods and `adopt`;
  - `channel-http`: the `Inbox` trait and its `bind_on` argument, `Account::previous_salt`, `Arrival.formerly`,
    `PlatformEndpoint::replace_platform` and `HttpChannel::set_platforms`;
  - `arc-swap` in `channel-http`, and `notify` in `app`.
- **Q6. How far "nothing lost" goes.**
  - Proposed: **at least once for incoming messages** (D2). A crash in one narrow instant answers one message
    twice.
  - Exactly once needs the engine to write `UserSaid` and the inbox mark in one transaction, a change inside
    `crates/engine`.
  - **Replies**: a reply written but not yet sent when serve crashes is not sent after the restart. A durable
    outbox, the same pattern in the other direction, would close that too. Proposed: **a follow-up plan**, since
    Meta's 24-hour window makes a late reply to an old message a judgement call.

## 7. Test delta

- **One existing test reversed, owner-approved:** `a_customer_id_never_appears_in_the_session_id` (W0).
- **Fixture edits:** the salt becomes the previous salt in the WhatsApp fixtures (W0). Webhook tests relying on
  the seen file move to the inbox (D2). Every assertion that changes is listed in its progress row before it
  changes.
- **Added:** about 30 tests: 1 in D1, 5 in D2, 1 in W0, 5 in W0b, 5 in W1, 3 in W2, about 8 in W3, and 3 in W4.
