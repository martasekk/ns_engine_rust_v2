# WhatsApp customers kept by their number, nothing they send lost, and WhatsApp changes without a restart

State: **Drafted 7 Dec. Revised the same day to an independent review (section 8) and to the owner's answers to
Q1-Q6 (section 0). The owner took every recommended answer to N1-N13 the same day (sections 0 and 6). Approved.
Building on branch `whatsapp-without-restart` (from main at `9762c18`, after S5 merged), 7 Dec: D1 done; see the
progress table in section 5. D2 to D6 done 8 Dec.** Base: branch `s5-owner-answers` at `31dba09`. Line numbers are on that HEAD. Build after
S5 is merged. Read-only research: nothing was compiled or run for this spec.

Packages: `ns-app`, `crates/core`, `crates/memory-sqlite`, `crates/channel-http`, `crates/channel-hub`,
`crates/engine` (two log lines only), `crates/evolution` (one optional setting). **Several steps add or change
public items of library crates.** Every one is listed in section 6.

Three parts, built in this order:
- **Part A (D1-D7): nothing a customer sends is lost.** This fixes a loss that exists today.
- **Part B (W0a-W0d): customers by their phone number, old customers kept.**
- **Part C (W1-W5): WhatsApp changes without a restart.**

## 0. The owner's answers (7 Dec)

Earlier the same day:
- **"spec it"** (live WhatsApp changes): Part C.
- **"i dont mind new dependency, i would rather check them on demand".** Serve does not poll on a timer.
- **"i want to keep whatsapp customers in the db, saved by their phone number".** A WhatsApp customer's session
  id becomes `<bot>/whatsapp/<their number>` (W0c). This reverses a rule kept since the runtime plan.
- **"i dont want to lose customer data after restart, they have to be there at all times, survive crashes
  etc".** Parts A and B.

To Q1-Q6 (final):
- **Q1:** serve reacts to file changes (W4). No "apply" button.
- **Q2:** log lines show only the bot and the last 4 digits of the number. The full number stays in the database
  and in `ns-app dump` (W0a).
- **Q3:** live reload is on by default, with no config key.
- **Q4:** a number listed under a bot that is not running is left out and logged. The rest is applied.
- **Q5:** a plain lock in `channel-http`, not the `arc-swap` dependency. No new dependency there (W1).
- **Q6:** at least once. A message whose turn already left a reply in the log is not run again: its saved reply
  is sent again (D6). A full reply outbox is left for a follow-up plan.

To N1-N13 (7 Dec, after the revision): **"Yes, all of them".** Every recommended answer in section 6 stands,
including the two further changed assertions of N4, the `deny.toml` as its own small task (N11) and the research
pass on Meta's sender ids before W0c is built (N13).

While building (8 Dec):
- **D3:** `GaveUp::ALL`, `as_str` and `parse` stay in `core` (not private code in D4). Their words are stored and
  never renamed.
- **D4:** queued rows go back to waiting only when serve asks (`SqliteStore::requeue_inbox`, called by serve at
  start, D7), not when the store opens, because other commands open the live file.

Known limit of D4/D5 as approved: a row whose turn failed stays queued until the next restart. In normal
running a failed turn is not retried, and each `replied` of that conversation reads from that row on.

**Found after D5, fixed 8 Dec (after the merge of D1-D7):** two messages with the same text and a failed turn
between could run a turn twice. Row 1 "ok" fails and writes nothing; row 2 "ok" is answered. `replied` for row 2's
reply walks from row 1, whose search finds row 2's turn, so row 1 is marked done with it. After a restart row 2
found no turn and was run again, tools included, breaking hazard 4a.5. The log cannot tell this from row 1 answered
and serve stopped before row 2 ran: it does not record which message a turn was for. The fix takes the side 4a.3
and N7 take, giving up rather than running twice. At `claim`, a row with no turn that was handed over in an
earlier life (`tries` of 1 or more) is given up (`already_acted`, kept in the inbox) when the row before it has
the same text and holds a turn written after this row was stored. **The cost:** a customer who sends the same text
twice, the second while the first is still being answered, and serve stops before the second's turn, gets no answer
to the second. Making it exact needs the message's id in the logged turn, a change to the stored events (4e) across
`core`, `engine`, `channel-hub` and `channel-http`. Tests:
`a_message_whose_turn_may_be_on_an_earlier_row_with_its_text_is_not_run_again` (failed before the fix with
`Run`) and `the_same_text_sent_after_the_earlier_turn_is_run_after_a_restart`.

## 1. Where customer data can be lost today (research, checked against the code 7 Dec)

1. **Stored data survives crashes, but a turn can be saved in half.** `SqliteStore::open`
   (`crates/memory-sqlite/src/lib.rs:375`) sets `journal_mode = WAL` and leaves `synchronous` at SQLite's
   default, `FULL`. Nothing pins it. `append` (`lib.rs:1164-1190`) saves each event with its own statement and no
   transaction, so a crash in the middle keeps the first events of a turn and loses the rest. D1 fixes both.
2. **A customer's message is in memory only until its turn ends.** The engine adds `UserSaid` to an in-memory
   log (`crates/engine/src/turn/run.rs:97`). It reaches the database at the end of the turn, together with
   `Replied` (`run.rs:1058-1062`), or earlier only when a tool that acts has just run
   (`turn/tools.rs:117-119`, `turn/accounting.rs:108-112`). A turn takes seconds. The first version of this spec
   said `UserSaid` is written when the turn starts. That was wrong.
3. **A WhatsApp message can be lost after it is accepted.** `hooks::delivery`
   (`crates/channel-http/src/hooks.rs:191`) answers Meta `200` once the message is in the bot's in-memory queue.
   Three ways it is lost:
   - **A crash, a kill or a restart** before the turn ends. Meta has its 200 and never sends it again.
   - **A full queue.** `seen.first_time` (`hooks.rs:214`) marks the message as seen before it is queued. If the
     queue does not take it within 2 seconds serve answers `503`. Meta retries, and the retry is thrown away as
     already seen. The comment at `hooks.rs:235-238` assumed the opposite.
   - **A bot with no queue** (`hooks.rs:220-224`): the same 503 after the same mark.
4. **A reply can be lost after it is written.** The reply is saved, then sent from memory (`send_replies`,
   `hooks.rs:123`). A crash in between leaves it saved but never sent. D6 sends it after the restart.
5. **Old customers would be orphaned by W0c.** Every WhatsApp customer so far is stored under
   `HMAC(salt, number)` (`whatsapp.rs:207-217`). W0b and W0c move them.
6. **The web and the socket** hold a live connection. A client that loses it sees that and resends. Out of scope.

## 2. What changes for the admin

- **Crash or restart at any moment:** every message serve accepted from WhatsApp is in the database before Meta
  hears 200. After the restart each one is answered, in order. What is not promised:
  - A reply can arrive twice, if serve stopped in the instant after Meta took it.
  - A message older than 24 hours is not answered after a restart: Meta refuses a reply that late. It is kept
    and logged.
  - A message that was tried 3 times without a reply is kept and logged, not tried again.
- **Customers by number:** `ns-app dump sales/whatsapp/420777123456` shows that customer's conversation with
  sales. Their facts are under `whatsapp/420777123456`, shared by every bot as since S4d. A customer from before
  the change is moved to their number the first time they write again: conversations, facts, summaries and flow
  state.
- **Log lines** show `sales/whatsapp/…3456`, never the whole number.
- **Live WhatsApp changes:** serve is told by the OS when `config.toml` or `.env` changes, and applies the
  WhatsApp part without a restart:
  - **Open:** the account gets finished, and the webhook opens. Messages that were waiting are answered.
  - **Close:** a secret is removed, or the last number goes. The webhook closes, and the log says why.
  - **Re-route:** a number moves between bots that are already running, or is added to or taken off one.
  - **Refresh:** a rotated access token, app secret or verification token takes effect, for conversations
    already open too.

  Everything else (models, personas, flows, modules, `[serve]`, `[http] listen`, adding or removing a bot) still
  needs a restart. The log says so with each applied change.

## 3. What it does not do (scope)

- **No new bots live.** A number under a bot that serve is not running is left out (Q4). The log names it and
  says that Meta's deliveries to it are refused until a restart.
- **No `[http]` listener live.** With `[http] listen` empty at start there is nothing to put a webhook on.
- **No other key is refreshed live.** Only the three WhatsApp variables (W2).
- **Old customers who never write again are not moved.** The hash cannot be reversed. Their data stays readable
  with `ns-app dump` under the old id.
- **No reply outbox.** A reply Meta refused 3 times is logged and given up, as today. Follow-up plan (Q6).
- **A failed turn is not retried while serve keeps running.** Its message stays in the inbox and is tried again
  at the next start, within the limits of section 2.
- **No engine change.** The engine still saves a turn at its end. The inbox holds the message until then.

## 4. Hazards this design is built around

### 4a. Nothing lost (Part A)

1. **Stored before it is acknowledged.** A delivery's messages go into an inbox table in `ns.sqlite`, in one
   transaction, before Meta gets its 200. The unique `(platform, message_id)` is the deduplication, so "seen" and
   "stored" are one act. A failed write is a 503 with nothing stored, and Meta's retry is taken.
2. **One way from the inbox to a bot.** The webhook only stores. One task per running bot, the pump, hands that
   bot's waiting rows to its queue in the order they were stored, and waits when the queue is full. The same
   code runs after a restart and in normal running, so there is no separate replay to get wrong:
   - It starts after the engines run, so 65 waiting messages cannot block the start (a queue holds 64,
     `crates/channel-hub/src/queues.rs:21`).
   - It attaches the reply route for each row before handing it over, so a message from before the restart has
     a way back to WhatsApp.
   - It needs the WhatsApp adapter. While WhatsApp is closed, rows wait.
   - A full queue is no longer a 503. The message is already safe, so Meta has nothing to retry.
3. **Handled or not is read from the conversation log.** Nothing in the engine marks a message. When a row is
   stored it records how far the event table had got (the highest row number). Later, the row's turn is the
   first turn of that conversation after that point whose `UserSaid` text is the row's text. Then:
   - **a turn with a reply:** the message was handled. It is never run again. If its reply has not been
     confirmed sent, the saved reply is sent again.
   - **a turn with no reply:** a tool had already acted when serve stopped. It is not run again, because the
     tool would act twice. It is logged and given up (N7).
   - **no turn:** the message is run, at most 3 times in all, and only while it is under 24 hours old.
4. **A row is done when its reply reaches Meta.** After Graph accepts a reply, the oldest queued row of that
   conversation whose turn holds that reply is marked done. The choice of row comes from the log, so a failed
   turn cannot shift the marks onto the wrong message.
5. **At least once.** A crash between Graph's answer and the mark sends that reply once more after the restart.
   No turn and no tool runs twice.
6. **A turn is saved whole.** `append` writes a turn's events in one transaction (D1). Otherwise hazard 3 could
   meet half a turn that a crash left behind.
7. **The access token is not stored.** A row keeps the customer's number and the business number. Each send
   takes the token from the adapter as it is at that moment (D2).
8. **The inbox does not grow for ever.** Done rows are deleted after 7 days, the length of Meta's retry window.
   Rows that were given up are kept: they can be the only copy of what the customer wrote (N8).

### 4b. Customers by number (Part B)

1. **The number is stored, and readable.** It is in session ids and fact scopes in `ns.sqlite`, and so in
   `ns-app dump`, in `NS_TRACE` files, in the evolution ledger's session references, and in what every tool is
   handed as its session (`turn/tools.rs:128`). A number can be personal data under GDPR. `ns.sqlite` and the
   trace folder are places to keep private, which they already should be.
2. **Log lines mask it (Q2).** On HEAD a WhatsApp session id is printed by seven places, not one:
   - `hooks.rs:143-148` and `hooks.rs:158-163` (a reply failed; a reply given up);
   - `crates/channel-hub/src/outbound.rs:131-134` and `:149-153` (no window holds the session; a window stopped);
   - `crates/engine/src/dispatch.rs:416` and `:420-423` (a turn failed; a turn panicked);
   - `crates/channel-hub/src/bot.rs:41-44`, an error text that line 416 then prints.

   All seven, and every new line of this spec, print `SessionId::masked()`: a last segment that is 8 or more
   digits is shown as `…` and its last 4.
3. **One format, and one bad id does not refuse a batch.** Meta's `wa_id` is stored as sent, after a check that
   it is digits only and at most 20 long. A message that fails the check is skipped and logged with its message
   id. The rest of the delivery is taken. Refusing the whole delivery would make Meta send all of it again.
   Whether Meta now sends ids that are not digits is not verified (N13).
4. **Moving an old customer keeps their history whole.** An event's hash covers the event, not its session id
   (`crates/core/src/event.rs:189-197`, `:354-360`), so changing the id keeps every hash chain valid. The move is
   one transaction over `events.session_id`, `session_digests.session_id` and `.scope`, `facts.scope`, and
   `embeddings.owner`. `artifacts` has no session column (`lib.rs:388-391`). The inbox holds numbers, never
   hashes.
5. **The old id stays inside the moved events.** Each `ModelCall` event records its fact scope
   (`crates/engine/src/trace.rs:541`), and events cannot be rewritten without breaking their hashes. So a moved
   log still says `whatsapp/<hash>` inside. Two effects:
   - The count of how often a fact was used is rebuilt from those records on every pass
     (`crates/evolution/src/fitness.rs:160`). Without a fix a moved customer's facts drop to zero. W0d fixes it.
   - Facts' provenance and the ledger's evidence may still name old ids. They are left as they are.
6. **Finding an old customer is one keyed lookup.** Matching `*/whatsapp/<hash>` in `events` is a scan of the
   whole table, because its key starts with the bot. So a small table, `old_customers`, lists every old id once
   and says whether it has been moved (W0b).
7. **Nothing is written under a moved id again.** A background summary or learning pass can read an old session
   just before the move and write just after. Every store write that names a session or a scope first looks its
   subject up in `old_customers` and uses the new id if it was moved. The lookup is skipped while the table is
   empty.
8. **A waiting message meets the move too.** The inbox keeps the bot and the number, not a session id. The
   session is worked out when the row is taken, and taking a row moves the customer first, in the same
   transaction. So no turn runs under an old id.
9. **Never two histories.** A customer is moved only while nothing is stored under their number. If both exist,
   nothing is merged and the log says so once. This happens to every returning old customer if serve runs for a
   while with the previous salt unset and it is set later. It is not a rare case, so the Keys tab says it.
10. **The old salt becomes "the salt of customers from before".** It is read only to find old ids, and it is
    optional. Removing it is warned about, not refused (N12).

### 4c. Live reload (Part C)

1. **Duplicate replies.** The endpoint keeps a reply route per conversation as a hub sink (`hooks.rs:56`,
   `:103`). The hub sends a reply to every sink of its session. A second WhatsApp endpoint would send each reply
   twice. **Serve has one WhatsApp endpoint for the whole process, created at start even when WhatsApp is
   closed. Opening, closing and replacing change what is inside it.**
2. **A rotated token must reach open conversations.** Today the reply task is started with the first message's
   address, token included (`hooks.rs:111-116`, `whatsapp.rs:158-161`). After D2 the address has no token, and
   after W1 each send reads the adapter of that moment.
3. **Stale key values.** At start `secrets::load_into_environment` (`app/src/admin/secrets.rs:112-118`) copies
   `.env` into the environment, and an exported variable wins. **Serve remembers which names came from `.env`. A
   reload reads those, and names set nowhere, from `.env` fresh.** No `set_var` at run time. A name fixed by the
   environment, as every name is under systemd's `EnvironmentFile=`, cannot be reloaded. Serve says which at
   start.
4. **Half-written files.** A config that does not load is not applied. Serve keeps what it has and logs once.
   One exception: a file refused only because `[whatsapp]` has no number left closes the webhook (N9). Today
   that file is refused (`app/src/bots.rs:222-224`, `:383-385`), so taking the last number away would change
   nothing.
5. **Watching.** A save by rename replaces the file, so serve watches the folder. The folder also holds
   `ns.sqlite-wal`, which changes all the time, so events are filtered by file name first. Serve reads 300 ms
   after the last matching event. An overflow or rescan event means "read both files". The watcher's callback
   thread only does a non-blocking send.
6. **A watcher that starts but never fires.** File events do not arrive on some network and container mounts.
   Serve logs `watching <folder>` at start, and the docs say a restart always applies everything.
7. **A swap during a delivery.** The adapter is copied out of the lock once per request, and the lock is never
   held across an await. A delivery during an app-secret rotation can fail its signature once. Meta retries it.

### 4d. Computations over data that grows

Sizes are assumptions, not measurements: up to 100,000 WhatsApp sessions, 10 million events, 100,000 inbox rows
in 7 days, and normally fewer than 100 rows waiting.

| What | Problem | Solution | Cost | Simpler option, and why not |
|---|---|---|---|---|
| "Have we stored this message?" | Deduplication by key | Unique index on `(platform, message_id)` | One index lookup per message | The seen file: not in the same transaction as the message |
| A bot's waiting rows | Queue read in order | Index on `(platform, bot, state, id)` | One range read per wake | A scan of the inbox: grows with 7 days of traffic |
| A row's turn in the log | Search after a known point | Read one session's events after the stored point, through the primary key | Tens of events, at worst one session's log | Compare clock times: breaks when the clock steps |
| An old customer's sessions | Match on the end of a key that is indexed from its start | A side table keyed by the old id, built once | One primary-key lookup per message; one pass over `events` when it is built | `LIKE '%/whatsapp/<hash>'` per message: a full scan each time. An expression index on `events`: one more index entry for every event, for ever |

Acceptance for these: query-plan tests (no scan of `events` or `inbox` on a per-message path) and one scaling
test (W0b). No research findings were given for Meta's id formats, so N13 asks for a research pass.

### 4e. Choices that are hard to undo

- **The number in session ids and fact scopes.** Persisted. Going back would need a second move.
- **The `inbox` and `old_customers` tables.** Persisted. Both are created with `IF NOT EXISTS` and can gain
  columns later.
- **The `Inbox` port in `core`** and the shape of `ReplyTo`. Public. The port has one implementor and one user.

## 5. Steps

Each step is one commit with `node scripts/verify.mjs` green, and a row in this plan's progress table. One
builder run does one step and stops there. Fast loop per step: `cargo check -p <crate>` and
`cargo test -p <crate>` with `--target-dir` and `-j 8`.

| Step | Crates | Gives later steps |
|---|---|---|
| D1 | memory-sqlite | A turn saved whole |
| D2 | channel-http | `ReplyTo { to, from }`; `Platform::conversation` |
| D3 | core | The `Inbox` port and its types. Lands alone, before D4 and D5 use it |
| D4 | memory-sqlite | `impl Inbox for SqliteStore` |
| D5 | channel-http | The endpoint stores, then answers; the pumps |
| D6 | channel-http | Done on send; the saved reply sent again |
| D7 | app | Serve wired; the restart tests |
| W0a | core, engine, channel-hub, channel-http | `SessionId::masked()` in every log line |
| W0b | memory-sqlite | `old_customers`, the move inside `claim`, redirected writes |
| W0c | channel-http, app | The session is the number; `conversation` gives the old id |
| W0d | evolution, app | Facts' usage counts follow the customer |
| W1 | channel-http | An endpoint that opens, closes and takes a new adapter |
| W2 | app | Key values that can be read again |
| W3 | app, channel-http | What the files want, as plain data |
| W4 | app | The watcher |
| W5 | app, docs | The page's wording, the docs, the manual check |

**Progress**

| Step | State | Commit | Notes |
|---|---|---|---|
| D1 | done 7 Dec | see `git log` | `open` pins `synchronous = FULL` beside WAL; `append` writes a turn's events in one transaction (`tx.commit`, rolled back when dropped). New tests `a_store_opens_with_full_synchronous_writes` (a guard: it passes without the change, the pragma was already `FULL`) and `a_turn_s_events_are_saved_together_or_not_at_all` (by reading: before D1 the first two events of the batch stayed; not run against the old code). No existing test changed |
| D2 | done 8 Dec | see `git log` | `ReplyTo` is `{ to, from }` (customer number, `phone_number_id`); `WhatsApp::reply` builds the URL and the `authorization` header from its own account at each send. New `Platform::conversation` (required) and `Conversation { session, formerly }`; `accept` takes `Arrival.session` from it; `formerly` is `None` until W0c. `MockReplyTransport::sent_headers()` (headers in a private field; `sent` and `sent()` unchanged). New tests `a_return_address_carries_no_secret` (run against the old code first: it failed with the token in the address) and `a_conversation_is_the_session_accept_gives`. Changed assertion (N4): `a_reply_is_a_graph_call_with_the_companys_own_token` now checks the token on what the transport received. Fixture edit: the `ReplyTo` in `a_graph_error_is_reported_rather_than_swallowed`, its assertion unchanged. `Platform` has one implementor (`WhatsApp`); nothing outside `channel-http` changed |
| D3 | done 8 Dec | see `git log` | In `core/src/traits.rs`, as the spec's sketch: `InboxRowId`, `InboxMessage`, `InboxRow`, `Claim`, `GaveUp`, `Sent` and the `Inbox` trait (errors `StoreError`, times passed in). Beyond the sketch: `GaveUp::ALL`, `as_str` and `parse`, so D4 stores the reason as a fixed word ("the types round-trip their states"). These three were not in the sketch; the owner kept them in `core` on 8 Dec (the alternative was private code in D4). The words are a stored format: never renamed. New tests `a_reason_given_up_reads_back_from_its_stored_word` (with a match that stops a new reason compiling until it is in `ALL`) and `the_inbox_is_object_safe`. No implementor yet (D4); no other crate changed |
| D4 | done 8 Dec | see `git log` | New `crates/memory-sqlite/src/inbox.rs`; `lib.rs` gains the `mod` line and one call in `open` (`ensure_inbox`). Table as specified, `UNIQUE (platform, message_id)`, index `inbox_waiting (platform, bot, state, id)`, plus a second index `inbox_conversation (platform, bot, customer, id)`: the earlier-row, later-row and oldest-running lookups are per message too. **Changed from the spec, owner's answer 8 Dec:** queued rows go back to waiting through new public `SqliteStore::requeue_inbox()`, which only serve calls (D7), not on `open`, because `dump`, `echo`, `budget` and `evolve` open the live file. New public `seed_inbox` as specified. **Readings of the spec, recorded:** (1) a row's turn is found after `log_mark` and after the turns of the conversation's earlier rows, taken in order, not only after the previous row's `turn_event`: that is empty until the row is done, so a second "ok" stored before the first one's turn was written and claimed after it would take the first one's turn (seen: with the literal floor `two_messages_with_the_same_text_take_two_turns` failed with `Resend { text: "one" }` where `Run` was expected); (2) the message of a turn is `Answered.typed` when present, else `UserSaid` (elements on, a typed option number); (3) `Overtaken` is read from the log: a turn with a reply after the row's floor, so it holds after a crash between Graph's answer and the mark; (4) the 24 hours count from `received`, not the platform's `at`, which is 0 when Meta's timestamp does not parse; (5) the limits apply only to a row with no turn; a `Resend` or `AlreadyActed` is decided first; (6) `claim` of a row that is not waiting, and `settle` of a row with no saved reply being sent, are errors; (7) `replied` marks only rows that ran (`Claim::Run`, no `turn_event` yet), matching the turn's `Replied` text; rows being resent are `settle`'s. **For D6:** `send_replies` must pass the reply's own text (`Replied`), not `fallback_text(labels)`, or no row is marked when elements are on. `formerly` is ignored with a `shortcut:` naming W0b. `receive` uses `ON CONFLICT (platform, message_id) DO NOTHING`, so any other failure fails the whole delivery. Tests: the 11 specified, plus `opening_the_store_again_leaves_handed_over_rows_alone`, `the_inbox_is_seeded_only_while_empty`, `a_message_typed_as_an_options_number_finds_its_turn` and `a_reply_abandoned_gives_its_message_up`. Query plans (from the test): every per-message statement is a `SEARCH`; the log mark is `SEARCH events` (MAX of rowid). No existing test changed |
| D5 | done 8 Dec | see `git log` | `PlatformEndpoint::new(platform, transport, inbox)`; `delivery` verifies, sorts, `inbox.receive`s the batch (customer and business ids, no session, no token), wakes the bots' pumps and answers `200 {"accepted": <new>}`; a failed store is a 503; the 2-second wait and its 503s are gone. New `src/pump.rs`: public `PlatformEndpoint::start(hub, bots)`, one task per bot; it reads `waiting` after the last row it is done with (batches of 32), asks the adapter for the conversation, attaches the reply route `ReplyTo { to: customer, from: business }`, then `claim`s: `Run` is `hub.hand_over` with no deadline; `Resend` and `GaveUp` are logged (D6). A per-bot `Notify` (`notify_one`, so a wake while the pump is busy is kept). A failed `waiting` or `claim` is logged and retried after 1 s; a bot with no queue is logged once and its pump ends, its rows wait. **Pulled forward from D7, owner's answer 8 Dec:** serve opens the store before the platforms, hands it to `shard_platforms` as the inbox, and calls `endpoint.start` for every bot once the dispatchers are spawned, so every commit answers WhatsApp. `[http] seen_path` is no longer read (a `shortcut:` in `factory.rs` names D7's seeding). `hooks.rs` module doc rewritten (so W5 need not). Tests: the four specified, in `tests/wire.rs`, with an in-memory `Inbox` whose `claim` is always `Run`; the fixture now also routes number 222 to beta and starts the pumps in `bound_with`; `factory.rs` tests pass a store as the inbox (6 call sites). No existing assertion changed; all 24 earlier wire tests pass, `a_repeated_message_id_runs_one_turn` and `a_batch_is_enqueued_in_timestamp_order` among them |
| D6 | done 8 Dec | see `git log` | `send_replies` sends through the new `PlatformEndpoint::send` (the same 3 attempts, now returning `Sent`) and then calls `inbox.replied(platform, bot, customer, session, reply.text, sent)`: the reply's own text, as its turn logged it in `Replied`, not the drawn `fallback_text` (seen: with the drawn text `a_delivered_reply_marks_its_message_done` failed, the inbox getting "What is it about?\nPlease send: ..."). A line said mid-turn (`Said`) marks nothing. `ensure_reply_path` takes the bot. Pump: `Resend { text }` sends the saved text with the same attempts, awaited, then `settle`s; `GaveUp` is one log line (message id, session, reason; masked in W0a). `start` also starts one trim task per endpoint (an `AtomicBool`): `inbox.trim(now - 7 days)` at once and then every 24 hours until the shutdown. The resent reply is its text only (a `shortcut:` in `pump.rs`; the docs line is W5's). Tests: the three specified, plus `the_inbox_is_trimmed_when_the_pumps_start`; the in-memory inbox records `replied`, `settle` and `trim`, and can answer `Resend`; a fixture `whatsapp_answering` queues Graph's answers. No existing assertion changed |
| D7 | done 8 Dec | see `git log` | `serve.rs`: the store opens as an `Arc<SqliteStore>` and gives the engines a `MemoryStore` handle and `shard_platforms` an `Inbox` handle. `seed_from_seen_file` runs right after the store opens, before any bind: when `[http] seen_path` names an existing file, its ids (new public `SeenIds::ids()`, `(bot, message id)` oldest first, a line with no tab skipped) become done rows through `seed_inbox`, which stores nothing once the inbox holds anything; the count is logged, and a store error stops the start. `start_pumps` runs after the dispatchers are spawned: `requeue_inbox()`, then `endpoint.start` per platform; the requeued count is logged, a store error stops the start. With WhatsApp closed, `log_waiting` counts each WhatsApp bot's rows with `waiting` (at most 10,000 per bot, then "at least"): no count method was added. The `shortcut:` in `factory.rs` became a plain note pointing at the seeding. **How the tests inject the transport:** they build the `PlatformEndpoint` themselves (the WhatsApp adapter, `MockReplyTransport`, the store), so `shard_platforms` is unchanged; its own tests cover the account checks. Tests: the three specified, in new `app/src/serve/restart.rs`, plus `ids_reads_back_the_file_as_bot_and_message_pairs` in `seen.rs`. Each life runs on its own tokio runtime, and a crash is that runtime shut down, so every task (webhook, pumps, engine, a reply on its way out) stops where it is and the next life opens the store file afresh. The engine is real (`Engine`, serve's `Dispatcher` with `TurnFailure::Isolate`) with an emitter that answers `re: <text>`; the crash test holds the first reply with a Graph that never answers. **Evidence:** with the requeue removed, `a_message_answered_before_the_crash_is_not_run_again` failed ("timed out waiting for the saved reply") and the other two passed. No existing test changed |
| W0a | done 8 Dec | see `git log` | `SessionId::masked()` in `core/src/event.rs` (the one new public item, N5): a last segment of 8 or more ASCII digits prints as `…` and its last 4, the bot and channel kept (`sales/whatsapp/…3456`); anything else prints whole, a `+` prefix included. Masked: the two `dispatch.rs` lines (a turn failed, a turn panicked), `bot.rs` (the error text the first of them prints), the two `outbound.rs` lines, the three `hooks.rs` lines (a reply failed, given up, and D6's "could not record a reply"), and the pump's `GaveUp` line. The pump's other lines print the message id and the bot, never the number; D7's serve lines print counts. Not masked, and not WhatsApp: `chat.rs` and `messages.rs` (web sessions). Tests: the three specified, in the existing `event.rs` test module. No existing test changed |

### D1 (`crates/memory-sqlite`): crash safety pinned, a turn saved whole

Start here: read `lib.rs:372-400` (open) and `:1163-1190` (append), and the two append tests at `:1863-1900`.
- `open` sets `synchronous = FULL` beside `journal_mode = WAL`, with a comment: a committed write survives a
  power cut.
- `append` wraps its inserts in one transaction. One fsync per turn instead of one per event.
- Tests:
  - `a_store_opens_with_full_synchronous_writes` reads both pragmas back. It passes today. It is a guard against
    a later change, and the commit message says so.
  - `a_turn_s_events_are_saved_together_or_not_at_all`: a batch whose third event repeats an id fails, and none
    of the batch is stored. It fails today.

### D2 (`crates/channel-http`): a return address without the token

Start here: read `platform.rs:28-62` and `:104-129`, `whatsapp.rs:99-217` and its tests at `:510-553`.
- **Public change:** `ReplyTo` becomes `{ to, from }`: the customer's number and the business number
  (`phone_number_id`). `url` and `headers` go.
- `WhatsApp::reply` builds the URL and the `authorization` header from its own account and graph version.
- **Public change:** a new required method `Platform::conversation(&self, bot: &str, customer: &str) ->
  Conversation`, with **new public type** `Conversation { session: SessionId, formerly: Option<SessionId> }`.
  `accept` uses it for `Arrival.session`. `formerly` is `None` until W0c.
- `MockReplyTransport` also records the headers it was given (**new public accessor** `sent_headers()`).
- Tests:
  - **Changed assertion (N4):** `a_reply_is_a_graph_call_with_the_companys_own_token` (`whatsapp.rs:511`). Its
    last assertion (`:528-531`) reads the token from `reply_to.headers`, a field that goes. It becomes: the
    transport was given `authorization: Bearer acme-token`. That is the stronger check: what was sent.
  - `a_graph_error_is_reported_rather_than_swallowed` (`:537`) builds a `ReplyTo` by hand. The fixture changes.
    Its assertion does not.
  - New: `a_return_address_carries_no_secret`, `a_conversation_is_the_session_accept_gives`.

### D3 (`crates/core`): the inbox port

Start here: read `core/src/traits.rs:325-340` (`StoreError`) and the head of the `MemoryStore` trait.
**New public trait and types in `core/src/traits.rs` (N1).** Errors are the existing `StoreError`. Times are
passed in, so the store reads no clock.

```rust
pub struct InboxRowId(pub i64);
pub struct InboxMessage { pub platform: String, pub bot: String, pub message_id: String,
                          pub customer: String, pub business: String, pub text: String, pub at: u64 }
pub struct InboxRow { pub id: InboxRowId, pub message: InboxMessage, pub received: Timestamp }
pub enum Claim { Run, Resend { text: String }, GaveUp(GaveUp) }
pub enum GaveUp { TooManyTries, TooOld, AlreadyActed, Overtaken, ReplyNotDelivered }
pub enum Sent { Delivered, Abandoned }

#[async_trait]
pub trait Inbox: Send + Sync {
    /// One transaction. Returns how many were new.
    async fn receive(&self, batch: &[InboxMessage], now: Timestamp) -> Result<usize, StoreError>;
    async fn waiting(&self, platform: &str, bot: &str, after: Option<InboxRowId>, limit: usize)
        -> Result<Vec<InboxRow>, StoreError>;
    /// Decides what to do with a waiting row (hazard 4a.3), moving the customer first (4b.8).
    async fn claim(&self, row: InboxRowId, session: &SessionId, formerly: Option<&SessionId>,
                   now: Timestamp) -> Result<Claim, StoreError>;
    /// A reply for this conversation was sent or abandoned (hazard 4a.4).
    async fn replied(&self, platform: &str, bot: &str, customer: &str, session: &SessionId,
                     text: &str, sent: Sent) -> Result<(), StoreError>;
    /// The saved reply of a `Resend` row was sent or abandoned.
    async fn settle(&self, row: InboxRowId, sent: Sent) -> Result<(), StoreError>;
    async fn trim(&self, done_before: Timestamp) -> Result<usize, StoreError>;
}
```
- Test: the types round-trip their states. Nothing else: the behaviour is D4's.

### D4 (`crates/memory-sqlite`): the inbox table

Start here: read D1's `open` and `append`, `load` at `lib.rs:1192-1220`, and hazards 4a.3, 4a.4 and 4a.8. New
file `src/inbox.rs`. `lib.rs` gains only the table and the `mod` line.
- Table `inbox (id INTEGER PRIMARY KEY, platform, bot, message_id, customer, business, text, at, received,
  log_mark, state, why, tries, turn_event)`, `UNIQUE(platform, message_id)`, index
  `(platform, bot, state, id)`. `state` is a Rust enum: waiting, queued, done, gave up.
- `impl nscore::Inbox for SqliteStore`:
  - `receive` inserts or ignores, and stores `log_mark = MAX(rowid)` of `events`.
  - `waiting` returns a bot's waiting rows in `id` order. Queued rows go back to waiting when serve starts
    (the process that queued them is gone), through **new public** `SqliteStore::requeue_inbox()`, which only
    serve calls (D7). Not on `open`: `ns-app dump`, `echo`, `budget` and `evolve` open the same file while serve
    runs (owner, 8 Dec).
  - `claim` follows hazard 4a.3. It checks the limits (3 tries, 24 hours), finds the row's turn after
    `max(log_mark, the turn_event of the row before it in this conversation)`, and records it in `turn_event`.
    `Overtaken` is a row with no turn while a later row of its conversation is answered. `formerly` is accepted
    and ignored until W0b, with a `shortcut:` comment that names W0b.
  - `replied` and `settle` follow hazard 4a.4. `trim` deletes done rows by `received`.
- **New public** `SqliteStore::seed_inbox(platform, ids, now)`: stores `(bot, message_id)` pairs as done rows,
  only while the inbox is empty. For the seen file (D7).
- Tests:
  - `a_message_is_stored_once`; `a_batch_is_stored_whole_or_not_at_all`.
  - `a_message_with_no_turn_is_run`; `a_message_whose_turn_replied_gets_its_saved_reply`.
  - `a_message_whose_turn_acted_without_a_reply_is_not_run_again` (the log holds `UserSaid` and a tool result).
  - `a_failed_turn_does_not_shift_the_marks`: row 1 has no turn, row 2 is answered, and row 2 is the one marked.
  - `two_messages_with_the_same_text_take_two_turns`.
  - `a_message_is_given_up_after_three_tries`; `a_message_older_than_a_day_is_not_run`.
  - `done_rows_older_than_the_retry_window_are_trimmed_and_given_up_rows_are_kept`.
  - `the_per_message_queries_use_an_index`: `EXPLAIN QUERY PLAN` for `receive`, `waiting` and `claim` shows no
    scan of `inbox` or `events`.

### D5 (`crates/channel-http`): store, answer, and one pump per bot

Start here: read `hooks.rs` whole (252 lines), `tests/wire.rs:579-720`, and hazard 4a.2. New file `src/pump.rs`.
- **Public change:** `PlatformEndpoint::new(platform, transport, inbox: Arc<dyn nscore::Inbox>)`. The inbox
  replaces `SeenIds` here, so `bind_on` does not change. One call site in `app` and one fixture in `wire.rs`.
- `delivery`: verify, read, sort by `at`, `inbox.receive(batch)`, wake the pumps, answer
  `200 {"accepted": <new>}`. A failed store is a 503. The 2-second wait and both of its 503s go
  (`hooks.rs:220-239`).
- **New public** `PlatformEndpoint::start(self: &Arc<Self>, hub: Arc<Hub>, bots: Vec<String>)`: one pump task
  per bot. A pump reads `waiting`, and for each row asks the adapter for the conversation, attaches the reply
  route with `ReplyTo { to: customer, from: business }`, and calls `claim`:
  - `Run`: `hub.hand_over`, with no deadline;
  - `Resend` and `GaveUp`: logged in D5, handled in D6.

  It keeps the id of the last row it handed over, so a failed state write cannot queue a row twice. It sleeps on
  a `tokio::sync::Notify` that `delivery` signals. A bot with no queue is logged once and its rows wait.
- `SeenIds` and `[http] seen_path` are no longer on the webhook path. `SeenIds` and its tests stay (D7 reads it).
- `tests/wire.rs` gets a small in-memory `Inbox` for its fixture: `claim` always answers `Run`.
- Tests:
  - `a_message_is_stored_before_the_platform_hears_200`: a store that fails gives 503 and nothing queued.
  - `a_full_queue_delays_a_message_and_loses_none`: 70 messages for one bot with nobody draining; every POST is
    a 200; once the bot drains, all 70 arrive in order (loss 1.3, and the 64-deep queue).
  - `messages_stored_before_start_are_handed_over_with_a_reply_route`: rows already in the inbox, then `start`;
    a reply the bot sends reaches `MockReplyTransport` with the right `to`.
  - `one_bot_s_full_queue_does_not_hold_up_another_bot`.
- Existing tests expected to hold with no assertion change: `a_repeated_message_id_runs_one_turn` (`:672`),
  `a_batch_is_enqueued_in_timestamp_order` (`:694`). If one needs a changed assertion, stop and ask.

### D6 (`crates/channel-http`): done on send, and the saved reply sent again

Start here: read `hooks.rs` `send_replies` and D5's `pump.rs`, and hazards 4a.3 to 4a.5.
- `send_replies`: after a reply is delivered or given up, `inbox.replied(.., reply text, Delivered | Abandoned)`.
- Pump, `Resend { text }`: sends the saved text with the same 3 attempts, then `settle`. It is awaited, so it
  goes out before a later message of that conversation is handed over.
- Pump, `GaveUp`: one log line with the masked session, the message id and the reason.
- The endpoint calls `inbox.trim(now - 7 days)` at `start` and once a day.
- Known limit, said in the docs: a reply sent again is its text. Choices that were drawn as numbered lines are
  not rebuilt (`hooks.rs:133`; elements are off by default).
- Tests: `a_delivered_reply_marks_its_message_done`, `a_saved_reply_is_sent_again_and_its_turn_is_not_run`,
  `a_reply_given_up_is_recorded_as_given_up`.

### D7 (`app`): serve wiring and the restart tests

Start here: read `app/src/serve.rs:105-227`, `factory.rs:259-334`, and the test at `serve.rs:324`.
- Serve keeps an `Arc<SqliteStore>` (`serve.rs:131`) and makes two handles from it: `Arc<dyn MemoryStore>` and
  `Arc<dyn Inbox>`.
- `shard_platforms` takes the inbox in place of the seen file (`factory.rs:320-331`).
- After the dispatchers are spawned (`serve.rs:211`), serve calls `store.requeue_inbox()` (D4), then
  `endpoint.start(hub, running bots)` (the `start` call landed with D5, owner 8 Dec; D7 adds the requeue before it). The order of the binds does not change.
- Once, if `[http] seen_path` names a file that exists and the inbox is empty: its ids are seeded as done rows.
  `SeenIds` gains a **new public** reader, `ids()`.
- With WhatsApp closed at start there is no endpoint until W1. Serve logs how many messages wait.
- Tests, with a real store file and real dispatchers:
  - `messages_accepted_before_a_crash_are_answered_after_the_restart`: 3 deliveries get 200 while no engine
    runs; everything is dropped; serve's parts are built again on the same file. **`MockReplyTransport` receives
    3 replies, in order, to the customer's number, with the business number in the URL.** Counting turns is not
    enough: the first version of this test would have passed with the customer getting nothing.
  - `a_message_answered_before_the_crash_is_not_run_again`: the log holds exactly one `UserSaid` for it, and its
    saved reply is sent once.
  - `seen_ids_from_the_file_are_not_run_again`.

### W0a (`crates/core`, `crates/engine`, `crates/channel-hub`, `crates/channel-http`): masked log lines

Start here: the seven places of hazard 4b.2, and `core/src/event.rs:7`.
- **New public method** `SessionId::masked(&self) -> String` (N5). Other ids print unchanged.
- The seven places print it. In `engine` that is two `eprintln!` arguments in `dispatch.rs`. Nothing else.
- Also the lines added since: the `Resend` and `GaveUp` lines of `crates/channel-http/src/pump.rs` (D5) and
  whatever D6 adds there.
- Tests: `a_number_is_shown_by_its_last_four_digits`, `a_web_session_is_shown_whole`,
  `a_short_or_mixed_subject_is_shown_whole`.

### W0b (`crates/memory-sqlite`): old customers, and the move

Start here: the schema at `lib.rs:378-391`, `:438-448`, `:527-540`, `:603-620`, the digest upsert at `:1569`,
D4's `claim`, and hazards 4b.4 to 4b.9. New file `src/moved.rs`.
- Table `old_customers (old_subject PRIMARY KEY, state, new_subject, at)`. State is an enum: waiting, moved,
  both.
- **New public** `SqliteStore::index_old_customers(channel)`: one pass that lists every `<bot>/<channel>/<32
  hex>` session and `<channel>/<32 hex>` scope. It runs once, guarded by a marker row. It is not on the port.
- `claim` with `formerly`: one lookup by primary key. Unknown or moved: nothing to do. Waiting: move the rows of
  hazard 4b.4 in the same transaction, or record `both` when the number already holds something.
- **New public** `SqliteStore::adopt(formerly, subject) -> Adopted::{Moved(n), Nothing, Both}` for tests and
  tools. `claim` calls the same code.
- Redirected writes (hazard 4b.7): `append`, `put_session_digest`, and the fact writes.
- Tests:
  - `an_old_customer_is_moved_to_their_number`: conversations on two bots, facts, a summary and embeddings; the
    hash chain verifies after.
  - `a_move_that_fails_leaves_the_old_ids_and_is_tried_again`.
  - `a_customer_with_both_histories_is_not_merged`, logged once.
  - `every_column_keyed_by_session_or_scope_is_moved`: checked against the schema, so a table added later
    cannot be forgotten.
  - `nothing_is_written_under_a_moved_id`: each write method of the port, with an old id, after the move.
  - `a_waiting_message_of_an_old_customer_runs_under_their_number`.
  - `finding_an_old_customer_does_not_scan`: the query plan uses the primary key. And a scaling test: `claim`
    with 1,000 and with 100,000 indexed old customers takes about the same time (within 3 times).

### W0c (`crates/channel-http`, `app`): a WhatsApp customer's session is their number

Start here: `whatsapp.rs:40-100` and `:204-217`, its tests at `:290-445`, `factory.rs:346-397`, `wire.rs:621-670`.
The switch and the move go live in this one commit, so no customer writes under a number before their history
can follow.
- `conversation`: `<bot>/whatsapp/<wa_id>`, and `formerly` = the old hashed id when a previous salt is set.
- `accept` skips and logs a message whose sender id fails the check of hazard 4b.3.
- **Public change:** `Account::session_salt` becomes `Account::previous_salt: Option<String>`.
- `app`: `[whatsapp] session_salt_env` keeps its name. It means "the salt customers from before are stored
  under", and it is optional. Serve calls `index_old_customers("whatsapp")` at start when it is set, and logs
  how many old customers still wait. With old customers waiting and no salt, it says they cannot be matched.
- Docs in code: `platform.rs:34-36`, the module doc of `whatsapp.rs` (`:8-20`), the schema label.
- Tests:
  - **Reversed, owner-approved (7 Dec):** `a_customer_id_never_appears_in_the_session_id` (`whatsapp.rs:394`)
    becomes `a_customer_s_session_is_their_number`.
  - **Reversed (N4):** in `a_signed_delivery_runs_a_turn_and_its_reply_goes_back_to_the_platform`
    (`wire.rs:621`), the assertion at `:641-645` that the session does not contain the number. It becomes: the
    session is `acme/whatsapp/15551234567`.
  - New: `one_bad_sender_id_is_skipped_and_the_rest_is_taken`, `a_previous_salt_gives_the_old_id`.
  - Fixtures that set a salt keep it as the previous salt (`whatsapp.rs:294-299`, `factory.rs:1209`, `:1503`).
    Any other assertion that compares a hashed id is listed in the progress row before it changes.

### W0d (`crates/evolution`, `app`): facts' usage counts follow the customer

Start here: `fitness.rs:100-200`, `pass.rs:22-135` and `:905-940`, `factory.rs:1137-1153`.
- **New public field** `PassConfig::scope_for: Option<Arc<dyn Fn(&SessionId) -> String + Send + Sync>>`,
  default `None` (N6). When set, a model call that names a scope is counted under `scope_for(its session)`, not
  under the scope written in the event. With `None` nothing changes, so no existing test is touched.
- `fitness::derive` keeps its signature and calls a new `derive_with(.., scope_for)`.
- `app` passes the same `fact_scope` mapping it gives the engine (`factory.rs:1137`).
- Tests: `a_moved_customer_s_facts_keep_their_counts`, `without_a_mapping_the_recorded_scope_counts`.

### W1 (`crates/channel-http`): one endpoint that opens, closes and takes a new adapter

Start here: `hooks.rs` and `pump.rs` as D6 left them, `server.rs:100-156`.
- **Public change:** `PlatformEndpoint::new(name, transport, inbox)`: created closed, with no adapter. Inside,
  a `std::sync::RwLock` holds the adapter and whether the door is open (an enum). The lock is never held across
  an await.
- **New public:** `open_with(&self, platform: Arc<dyn Platform>)` opens, or replaces the adapter, and wakes the
  pumps. `close(&self)` closes the door and keeps the adapter, so turns already taken still get their replies.
- Closed: deliveries and the verification answer 404. `Serve.platforms` (`server.rs:106`) does not change.
- **Added 7 Dec (S5 branch review, owner):** a delivery refused while closed is logged: the first, then a count at
  most once a minute, no payload. An already-subscribed account whose secret goes missing otherwise goes quiet
  with only the start line as a sign.
- Pumps wait while there is no adapter.
- Tests (`wire.rs`):
  - `a_webhook_opened_after_the_bind_takes_deliveries`;
  - `a_closed_webhook_answers_404_and_still_sends_the_replies_it_owes`;
  - `a_replaced_adapter_sends_the_next_reply_of_an_open_conversation_with_its_token`;
  - `a_redelivery_after_a_replacement_is_still_a_redelivery`;
  - `reopening_does_not_send_a_reply_twice`;
  - `messages_waiting_while_closed_are_answered_when_it_opens`;
  - `a_delivery_to_a_closed_webhook_is_logged_and_counted` (added 7 Dec).

### W2 (`app`): key values that can be read again

Start here: `app/src/admin/secrets.rs:95-140`, `factory.rs:301-317` and `:376-388`.
- `secrets::load_into_environment` returns the names it set. New `secrets::current(dir, from_file, name)`:
  `.env`'s value now for those names and for names set nowhere, the exported value otherwise.
- `whatsapp_account` and `shard_platforms` take a lookup in place of `std::env::var` (`factory.rs:309`, `:377`).
- Serve logs at start which of the three WhatsApp names are fixed by the environment.
- Tests: `a_value_from_the_env_file_is_read_again_after_it_changes`,
  `an_exported_value_beats_the_env_file_on_a_reload_too`, `a_removed_value_reads_as_unset`.

### W3 (`app`, `crates/channel-http`): what the files want, as plain data

Start here: `factory.rs:246-397`, `bots.rs:205-230` and `:370-396`.
- `channel-http`, **new public:** `whatsapp::routes(numbers, running) -> Routes { kept, left_out }`. The rule of
  Q4 lives in the library.
- `app`: `factory::whatsapp_wanted(set, http, lookup) -> Result<Wanted, StartupError>`, where `Wanted` is
  `Open { account, numbers, verify_token, graph_version }` or `Closed { why }`. This is today's
  `shard_platforms` and `whatsapp_account` returning data. `shard_platforms` is rewritten on top of it, so the
  start and the reload cannot disagree. No `Result<_, String>`.
- `bots.rs`: `[whatsapp]` with no number becomes its own `BotError` variant with the same message, so a reload
  can tell it apart (N9). A start still refuses it.
- No diff of the rest of the config (N10).
- Tests: open, close, re-route, refresh, a number left out, a config that does not load, and
  `[whatsapp]` with no number closes on a reload and is refused at start.

### W4 (`app/src/serve.rs`): the watcher

Start here: `serve.rs:105-227` as D7 left it, and hazards 4c.4 to 4c.6.
- **New dependency: `notify`**, in `app` only (N11).
- A task watches the config folder as hazard 4c.5 says. On a change it loads the files with the existing
  loaders, asks `whatsapp_wanted`, and calls `open_with` or `close`. That is wiring: every decision is in
  `channel-http` or in the loaders.
- It logs what changed and the numbers left out, each only when different from the last time. With each applied
  change: "anything else changed in config.toml waits for a restart".
- A watch that cannot start is one line, and then WhatsApp changes need a restart. No `[http] listen`: no
  watcher.
- Tests (temp folder, waits with a deadline):
  - a verification token written to `.env` opens the handshake;
  - a removed app secret gives 404;
  - a moved number reaches the other bot's queue;
  - a rotated access token is on the next reply of an open conversation.

### W5 (the admin page and docs)

- Saves of WhatsApp fields and of the three WhatsApp variables say "a running ns-app serve picks this up at
  once". The Keys tab labels the previous salt and warns before it is removed (N12).
- `connecting-clients.md` (the seen-file lines at `:313`, `:326`, `:402`, the "never becomes a session id"
  rule, the salt paragraph, the closed-webhook paragraph at `:347-353`), `config.example.toml`'s `[whatsapp]`, `channel-http/examples/serve-config.toml:30`,
  the table in `channel-http/src/lib.rs:13`, `config.rs:195`,
  `schema.rs:557`. Also the known limit from D6: a reply sent again after a restart is its text; choices it
  drew as numbered lines are not drawn again. (The `hooks.rs` module doc was rewritten in D5.)
- Manual check, on a test Meta app:
  - verify the webhook while serve runs;
  - send a message and kill serve before it answers; restart, and the reply comes once;
  - a customer from before the change writes, and their history is moved;
  - move the number to the other bot and write again;
  - rotate the access token and write again in the same conversation.

## 6. Questions for the owner

Q1-Q6 are answered (section 0). N1-N13 came with the revision; the owner took every recommended answer on 7 Dec
(section 0). They are kept here as the record of what was decided.

- **N1. A new port in `core`.** The `Inbox` trait and six small types in `core/src/traits.rs` (D3).
  **Recommended: yes.** The project rule puts every port there, and `memory-sqlite` can then implement it with no
  adapter in `app`. The review preferred `core` untouched. The alternative is the trait in `channel-http`, as
  `Platform` is, and a thin adapter in `app`.
- **N2. One path from the inbox to a bot (the pumps).** The webhook answers 200 once the message is stored. A
  full queue no longer gives 503. **Recommended: yes.** It removes the startup deadlock, the lost retry and a
  race between two deliveries of one message, and a restart runs the same code as normal running. The review's
  shape (queue inside the request, a separate replay at start) needs a reordered start and a claim state.
- **N3. Public changes in `channel-http`.** `ReplyTo { to, from }`; `Platform::conversation` and `Conversation`;
  `PlatformEndpoint::new` (twice: D5, then W1), `start`, `open_with`, `close`; `Account::previous_salt`;
  `MockReplyTransport::sent_headers`; `SeenIds::ids`; `whatsapp::routes` and `Routes`. `HttpChannel::bind_on`
  does not change. **Recommended: yes.**
- **N4. Two existing assertions change, beyond the one already approved.**
  - `whatsapp.rs:528-531`: the token is asserted on what the transport received, not on the return address (D2).
  - `wire.rs:641-645`: "a phone number must not become a session id" is reversed (W0c). It is the same rule as
    the approved reversal, in a second test.

  **Recommended: yes to both.** No other existing assertion is planned to change. If a build finds one, it stops
  and asks.
- **N5. Masking reaches three more crates.** `SessionId::masked()` in `core`, two log lines in `engine`, three
  places in `channel-hub` (W0a). The rule: a last segment of 8 or more digits shows `…` and its last 4.
  **Recommended: yes.** There is no way to mask the dispatcher's lines from outside the engine.
- **N6. `crates/evolution` gets one optional setting**, `PassConfig::scope_for` (W0d). **Recommended: yes.** The
  alternative is to accept that a moved customer's facts restart their counts at zero.
- **N7. A turn that had already acted when serve stopped** (a tool ran, no reply was saved). It is not run
  again. **Recommended: say nothing to the customer and log one line.** It needs a crash in the seconds between
  a tool acting and the reply being saved. A fixed notice ("we got your message, please write again") needs a
  text per bot and belongs with the reply outbox.
- **N8. Limits.** 3 tries; 24 hours; done rows deleted after 7 days; rows given up kept for ever, with a count
  logged at start. **Recommended: as written.**
- **N9. Taking the last number away.** The file is refused today (`[whatsapp]` with no number). **Recommended:
  on a reload this one refusal closes the webhook.** The owner took the number away, and a bot that keeps
  answering on it is the worse failure. The alternative: it closes only when `[whatsapp]` is removed too.
- **N10. What stays in `app` for Part C.** The pumps, the open, close and replace, the routing and the
  left-out rule are in `channel-http`. `app` keeps: reading `.env` and `config.toml` with the loaders that
  already live there, and the watcher task that calls them. The planned diff of "what else changed" is dropped,
  so no new rule is written in `app`. The log says "anything else waits for a restart" instead of naming it.
  **Recommended: yes.** Naming what else changed needs a config diff, which belongs in `ns-settings` (cleanup
  Phase 4), a crate that does not exist yet.
- **N11. `notify` in `app`.** Q1 approved reacting to file changes. This names the crate. There is no
  `deny.toml` in the repo. `verify` runs `cargo deny check advisories bans sources` with cargo-deny's defaults
  (`scripts/verify.mjs:117`), so the new crate and what it pulls in get the advisory and source checks, and no
  licence check. **Recommended: yes, and a `deny.toml` as its own small task.** The version is chosen and its
  docs read at build time.
- **N12. Removing the previous salt.** The first draft refused it while old customers remain. That needs the
  admin process to open the store, and editing `.env` by hand gets around it. **Recommended: warn on the Keys
  tab, do not refuse.** Serve says at start when old customers wait and the salt is unset.
- **N13. Sender ids that are not digits.** The review says Meta may now send business-scoped ids or usernames
  for some users. This was not checked. **Recommended: a short research pass on Meta's current webhook docs
  before W0c is built.** Until then such a message is skipped and logged. That is a lost message, so the answer
  matters.

## 7. Test delta

- **Existing tests whose assertions change (3):**
  - `a_customer_id_never_appears_in_the_session_id` (`whatsapp.rs:394`): reversed. Owner-approved 7 Dec.
  - `a_signed_delivery_runs_a_turn_and_its_reply_goes_back_to_the_platform` (`wire.rs:621`): one assertion
    reversed, for the same reason. N4.
  - `a_reply_is_a_graph_call_with_the_companys_own_token` (`whatsapp.rs:511`): one assertion moved from the
    return address to the transport. N4.
- **Fixture edits, assertions unchanged:** the `ReplyTo` built by hand in
  `a_graph_error_is_reported_rather_than_swallowed`; the `whatsapp()` helper in `wire.rs:579-594` (D5, W1); the
  salt in `whatsapp.rs:294-299`, `factory.rs:1209` and `:1503`.
- **Untouched:** the four `SeenIds` tests; the fitness tests; `two_bots_numbers_give_one_customer_one_subject`.
- **Added:** about 62. D1 2, D2 2, D3 2, D4 15, D5 4, D6 4, D7 4, W0a 3, W0b 8, W0c 2, W0d 2, W1 6, W2 3,
  W3 about 8, W4 4.

## 8. The review (7 Dec) and what the spec now does

Verdict: Part A rework; Parts B and C approve with changes. Each finding was checked against the code on HEAD.

| Finding | Holds? | What the spec does now |
|---|---|---|
| `UserSaid` is saved at the end of the turn, not the start | Yes (`run.rs:97`, `:1058-1062`) | Section 1.2 corrected. Handled or not is read from the log (4a.3). |
| M1. Marking a row done needed `core` and `engine` changes | Yes (`Incoming` has no such field, `action.rs:328-337`) | No engine change. A row is matched to its turn in the log (D4) and marked when its reply is sent (D6). `core` gets the port (N1). |
| M2. Replay at start deadlocks, and its replies go nowhere | Yes (`queues.rs:21`; `serve.rs:183-211` builds engines after the binds; `ensure_reply_path` is private, `hooks.rs:93`) | Pumps in `channel-http`, started after the engines, attach the route and wait while WhatsApp is closed (D5, W1). The restart test asserts the replies (D7). The binds are not reordered. |
| M3. The inbox would store the token; a rotated token misses open conversations | Yes (`whatsapp.rs:158-161`, `hooks.rs:111-116`) | `ReplyTo { to, from }`; the token is read at each send (D2, W1). |
| M4. A retried message runs its actions again | Yes | A turn with a reply is not run again and its reply is sent again; a turn that acted without a reply is not run again; 3 tries (4a.3, N7). |
| M5. A full scan on every message | Yes (the key is `(session_id, id)`, `lib.rs:378-387`) | The `old_customers` table, one keyed lookup (W0b). |
| S1. Moved facts lose their counts; the old id stays in events | Yes (`trace.rs:541`, `fitness.rs:160`) | W0d; hazard 4b.5 says what stays. |
| S2. Moves race with running work; "both" is not rare | Yes | The inbox holds the number; `claim` moves first; writes are redirected (4b.7, 4b.8). 4b.9 reworded. The redirect was chosen over a conditional digest write, which could change existing digest tests. |
| S3. One bad sender id refuses the batch | Yes (`accept` returns one `Err`) | Skipped and logged (4b.3, W0c). Meta's id formats: N13. |
| S4. The last number cannot be taken away | Yes (`bots.rs:222-224`, `:383-385`) | N9. |
| S5. Two deliveries of one message both queued; the seen file | The first cannot happen with one pump per bot | The seen file is seeded once (D7). |
| S6. `append` is not one transaction | Yes (`lib.rs:1164-1190`) | D1. |
| S7. Trimming cannot run in `evolution` | Yes (`evolution` does not depend on `memory-sqlite`) | The endpoint trims at start and daily (D6). |
| S8. `String` errors; logic in `app`; the trait outside `core` | Yes | `StoreError` and `StartupError`; the endpoint's logic is in `channel-http` (N10); the port is in `core` (N1). `replace_platform` is gone: `open_with` cannot fail. |
| S9. Pass the inbox to `PlatformEndpoint::new` | Taken | D5. `SeenIds` does not implement the port: the port now does more than remember ids. |
| S10. List every public item; keep an `Arc<SqliteStore>` | Taken | N3, D3, D4, W0b; D7 (`serve.rs:131`, not `:124`). |
| S11. `restart_for` must know the live keys | Dropped | There is no diff any more (N10). |
| S12. Watcher details | Taken | Hazards 4c.5 and 4c.6. |
| Order by row, trim by `received` | Taken | D4. |
| Replies older than 24 hours | Taken | Not run, kept, logged (section 2, N8). |
| Docs to update | Taken | W0c and W5. |
| A lock, not `arc-swap` | Taken (Q5) | W1. |
| Privacy points | Taken | 4b.1 (tools, ledger), 4c.3 (systemd), N12 (the salt). |
| D1's pragma test passes today | Yes | Said in D1; the transaction test fails today. |
| There is no `deny.toml` | Yes | N11. |
| The number is in more than one log line | Yes: seven places | 4b.2, W0a. |

## 9. Risks and cost

- **The store has one connection.** A delivery waits behind whatever holds it: a slow search, or the one-time
  pass of `index_old_customers`. A late 200 makes Meta send again, and the unique key absorbs that. If it shows
  up in practice, the inbox gets its own connection.
- **Build and test time.** About 62 tests. The scaling test in W0b builds 100,000 rows. `notify` adds a few
  crates to the app build.
- **Maintenance.** Two new tables and one new port. The seen file and `SeenIds` can go once no deployment has
  the file: a later cleanup, with the owner's yes, because it deletes tests.
- **Coupling.** S5 must merge first (`bots.rs`, `factory.rs` and `serve.rs` are shared with it). CE-5 (WhatsApp
  buttons) will touch `send_replies` and the resend of D6.

## 10. Not verified

- Meta's side: the format of sender ids (N13), the 24-hour reply window and the 7-day retry window. No web
  lookup was done.
- That bundled SQLite's default `synchronous` is `FULL`. The review checked the build flags. This revision did
  not repeat it.
- `notify`: its current version, its API, and its behaviour on network and container mounts.
- What the engine does when a turn is run again after a tool acted. This is why such a turn is not run again.
- Whether other error texts, beyond the seven places, carry a session id into a log line.
- The full list of store write methods that take a session or a scope (W0b's redirect). The builder lists them.
- Whether `app` tests near `factory.rs:1200` and `:1503` assert on a hashed session id.
- That the update triggers of `session_digests_fts` (`lib.rs:547-560`) cope with a changed `session_id`, and
  what `embeddings.row_id` points at.
