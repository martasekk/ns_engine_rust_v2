# WhatsApp without a restart: a running `ns-app serve` opens, closes and re-routes its webhook

State: **Drafted 7 Dec, not reviewed, not approved.** Asked for by the owner on 7 Dec, after the S5 review fix
that lets serve start with WhatsApp unfinished ("can it be hotswapped in?" … "yes, spec it"). Base: branch
`s5-owner-answers` at `b35d617`. Line numbers are on that HEAD. Build after S5 is merged. Read-only research:
nothing was compiled or run for this spec.

Packages: `ns-app`, and `crates/channel-http`. **W1 adds public items to a library crate**
(`PlatformEndpoint::replace_platform`, `HttpChannel::set_platforms`), which needs the owner's approval (Q5).

## 1. What changes for the admin

Today the WhatsApp webhook is decided once, when `ns-app serve` starts (`factory::shard_platforms`,
`app/src/factory.rs:250`). Since the S5 review, an account that is not finished yet no longer stops serve: the
webhook stays closed and the start says why. Finishing it still needs a restart.

After this plan, a running serve notices within a few seconds when `config.toml` or `.env` changes, and applies
**the WhatsApp part** without a restart:

- **Open.** The account gets finished: a secret or the verification token set, `whatsapp_verify_token_env`
  named, the first number listed. The webhook opens.
- **Close.** A secret is removed, or the last number goes. The webhook closes, and the log says why.
- **Re-route.** A number moves from one running bot to another, or is added to or taken off a running bot.
- **Refresh.** A rotated access token, app secret or verification token takes effect.

The log says what it did in one line each time, for example `WhatsApp: open; 111 → sales, 222 → returns`.
Everything else in the files still needs a restart: models, personas, flows, modules, `[serve]`, `[http] listen`,
and adding or removing a bot. When a change touches any of those, the log says so once.

## 2. What it does not do (scope)

- **No new bots live.** A number listed under a bot that serve is not running (added after the start) is left
  out, and the log names it: `555 is listed under bots that start at the next restart: new_bot`. Building an
  engine, a hub queue and a dispatcher at run time is the big version, and stays out (Q4).
- **No `[http]` listener live.** With `[http] listen` empty at start, there is no listener to put a webhook on.
  The log says the change needs `[http] listen` and a restart.
- **No other key is refreshed.** A rotated LLM key or signing key still needs a restart. The re-read keys are
  only the four WhatsApp variables (section 4, W2).
- **The session salt is not changed live** (Q2).

## 3. Hazards this design is built around

1. **Duplicate replies.** Each `PlatformEndpoint` keeps the reply path of every conversation it served in the last
   hour, as a hub sink (`crates/channel-http/src/hooks.rs:51`, `ensure_reply_path`). The hub sends a session's
   replies to every sink attached to it. If a swap built a *second* WhatsApp endpoint, a customer mid-conversation
   would get one path on each and every reply twice. **Rule: serve has one WhatsApp endpoint for the whole
   process, created the first time it opens. A swap replaces the adapter inside it (W1), and closing takes it out
   of the routing map without dropping it.** Its open reply paths and its already-answered ids survive every swap
   and every close, so a turn already accepted still gets its answer.
2. **Redeliveries after a swap.** Meta retries for up to seven days. `SeenIds` lives in the endpoint, so (1)
   keeps it too. A redelivery after a swap is still a redelivery.
3. **Stale key values.** At start `secrets::load_into_environment` (`app/src/admin/secrets.rs:112`) copies `.env`
   into the process environment, and a variable exported by the shell wins. After that serve cannot tell the two
   apart, so re-reading the environment would return the *old* `.env` value. **Rule: at start, remember which
   names came from `.env`. On a reload, those names, and names set nowhere, are read from `.env` fresh; a name
   the shell exported keeps its exported value.** No `set_var` at run time: other threads read the environment,
   and edition 2024 marks it unsafe for that reason.
4. **Half-written files.** The admin writes by rename (S5g), so serve sees the old file or the new one. A hand
   editor may save in two steps. A config that does not load, or that `load_bots` refuses, is not applied: serve
   keeps what it has, logs the refusal once, and tries again at the next change.
5. **A swap during a delivery.** The adapter is read once per request (`arc-swap`, already a workspace
   dependency). A delivery that began on the old adapter finishes on it, verified with the old app secret. Meta
   signs with whatever the app secret is at Meta, so a delivery during a rotation can fail its signature once.
   Meta retries it, and the retry meets the new secret. The same is true today across a restart.
6. **A number taken from a bot mid-conversation.** The reply path keeps answering that conversation's turns
   already accepted. The next message on that number goes to the new bot. That is the meaning of moving a number.

## 4. Steps

Each step is one commit with `node scripts/verify.mjs` green, and a row in this plan.

### W1 (`crates/channel-http`): one endpoint that lives, an adapter that swaps, a routing map that swaps

- `PlatformEndpoint.platform` becomes `ArcSwap<Arc<dyn Platform>>`. **New public:**
  `PlatformEndpoint::replace_platform(&self, platform: Arc<dyn Platform>)`. The name must stay the same: a
  different name is a programming error, refused with `Err`. `accept`, `verification` and `send_replies` read
  the current adapter at each call, so a reply sent after a token rotation uses the new token.
- `Serve.platforms` (`server.rs:106`) becomes `ArcSwap<HashMap<String, Arc<PlatformEndpoint>>>`. **New public:**
  `HttpChannel::set_platforms(&self, platforms: Vec<Arc<PlatformEndpoint>>)`, replacing the map in one store.
  `HttpChannel` keeps an `Arc<Serve>` for it. `bind_on`'s signature does not change.
- Tests (`crates/channel-http/tests/wire.rs`, new):
  - `a_webhook_set_after_the_bind_takes_deliveries`: bind with none (404), `set_platforms`, then 200.
  - `a_closed_webhook_still_answers_the_turns_it_took`: deliver, `set_platforms(vec![])`, and the reply is
    still sent; a new delivery is 404.
  - `a_replaced_adapter_sends_the_next_reply_with_its_token`: a fake transport records the token of each send.
  - `a_redelivery_after_a_replacement_is_still_a_redelivery`.
  - `reopening_does_not_send_a_reply_twice`: close, then reopen the same endpoint mid-conversation, and one
    reply arrives, not two.

### W2 (`app`): key values that can be read again

- `secrets::load_into_environment` returns the names it set, kept by serve as `FromEnvFile`.
- New `secrets::current(dir, from_file: &FromEnvFile, name) -> Option<String>`. For a name that came from `.env`
  or is set nowhere, it gives `.env`'s value now. Otherwise, the exported value. Blank counts as unset.
- `factory::whatsapp_account` and `shard_platforms` take a `lookup: &dyn Fn(&str) -> Option<String>` instead of
  calling `std::env::var`. The start passes the environment, the reload passes `secrets::current`.
- Tests: `a_value_from_the_env_file_is_read_again_after_it_changes`,
  `an_exported_value_beats_the_env_file_on_a_reload_too`, `a_removed_value_reads_as_unset`.

### W3 (`app`): what the files want, worked out without touching the running process

- New `factory::whatsapp_wanted(text, root, running: &[String], lookup) -> Result<Wanted, String>`:
  - `load_bots(text, root)` must succeed, or `Err` with its message. A file that would not start is never
    applied.
  - `Wanted::Open { platform: WhatsApp, routes, salt }` or `Wanted::Closed { why }`, from the same rules as at
    the start (`shard_platforms`).
  - `left_out`: numbers listed under bots not in `running`, with those bots.
  - `restart_for`: the top-level tables and `[[bots]]` keys outside WhatsApp that differ from what serve started
    on (it keeps its start text). Compared as parsed TOML values, so comments and order do not count.
- `shard_platforms` is rewritten on top of it, so the start and the reload cannot disagree.
- Tests: one per row of section 1 (open, close, re-route, refresh), plus `left_out`, `restart_for` (a model
  change is named, a comment is not), and a config that does not load giving `Err`.

### W4 (`app/src/serve.rs`): the watcher

- After the listeners are up, a task polls the length and modified time of `config.toml` and `.env` every
  **2 seconds** (a constant; Q1). On a change it reads both, works out `whatsapp_wanted`, and applies it:
  - Open: on first use, create the one endpoint and keep it for the process. Otherwise `replace_platform`. Then
    `set_platforms(vec![endpoint])`.
  - Closed: `set_platforms(vec![])`. The endpoint is kept (hazard 1).
  - A different salt from the running one: not applied (Q2). The rest of the change is applied with the old salt,
    and the log says the salt takes effect at the next restart, when every WhatsApp customer starts as a new
    subject.
  - It logs one line for what changed and one for `left_out` and `restart_for`, each only when it differs from
    the last time.
- No `[http] listen` at start: no watcher, and one line at start saying WhatsApp changes then need a restart.
- `serve` stops the task with the rest at shutdown.
- Tests: `serve.rs` gets a test that runs the watcher on a temp folder with a short interval:
  - write the verification token into `.env`, and the webhook answers Meta's handshake;
  - remove the app secret, and it is 404;
  - move a number, and a signed delivery reaches the other bot's queue.

### W5 (the admin page and docs)

- Saves of WhatsApp fields and of the four WhatsApp variables now say "a running ns-app serve picks this up
  within a few seconds" instead of "restart". Others keep "restart".
- `docs/connecting-clients.md`: the paragraph added in the S5 review gains the live reload, and section 2's
  limits. `config.example.toml`'s `[whatsapp]` comment says the same in one line.
- The manual check: serve on a test Meta app, verify the webhook from Meta's dashboard while serve runs, send a
  message, move the number to the other bot, send again.

## 5. Questions for the owner

- **Q1. How does serve notice?** Proposed: **it polls the two files every 2 seconds.** No new dependency, and the
  same on Windows and Linux. The alternatives:
  - a file-watch crate (`notify`): a new dependency and its platform quirks, for a 2-second saving;
  - a reload endpoint on serve's HTTP port: a new authenticated route on a public port;
  - a signal: Windows has no SIGHUP.
- **Q2. The session salt.** Customer subjects are `HMAC(salt, phone number)`. A new salt makes every WhatsApp
  customer a stranger to their facts and conversations. Proposed: **never changed live.** A changed salt is logged
  and takes effect at the restart, as it does today. Alternative: apply it live like the other secrets.
- **Q3. On by default?** Proposed: **yes, with no config key.** It only ever opens or closes the webhook as the
  files say, and the files are what a restart would read anyway.
- **Q4. A number for a bot serve is not running.** Proposed: **left out and logged**, the rest applied.
  Alternative: refuse the whole change until a restart.
- **Q5. The public items in `channel-http`.** `PlatformEndpoint::replace_platform` and
  `HttpChannel::set_platforms` (W1), and `arc-swap` as a dependency of `channel-http`. Needed for any live swap.

## 6. Test delta

Only additions: 5 in `channel-http`, 3 in `secrets`, about 8 in `factory`, 1 in `serve`. No assertion of an
existing test changes. `shard_platforms`' tests keep their assertions; only their call gains the `lookup`
argument (W2), which is a signature change, not an assertion change.
