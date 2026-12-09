# Connecting things to the engine

One `ns-app serve` process hosts all your bots, and each bot can be
reached four ways at once. A customer with a browser tab open, the same
customer's desktop app, and that customer messaging you on WhatsApp
are **one conversation** — the engine is handed the same session id for all
of them and has no field with which to ask which was which.

| way in | who it is for | port | reply arrives |
|---|---|---|---|
| TCP, one JSON object per line | desktop apps, scripts, anything that can hold a socket | `[serve] listen` | on the same socket |
| `GET /chat`, upgraded to a WebSocket | a custom web chat window, and desktop apps that would rather speak HTTP | `[http] listen` | on the same socket |
| `POST /v1/messages` | `curl`, a cron job, another back end | `[http] listen` | in the response |
| `POST /hooks/<platform>` | WhatsApp, and platforms shaped like it | `[http] listen` | as a call to the platform's API |

Everything below the transport is shared: one queue per bot, one engine per
bot, one store for all of them, one set of windows per session (`ns-channel-hub`). Adding a way
in does not add an engine, a store, or a second copy of a conversation.

**Every message is stored before it runs.** A chat window's message, a `POST /v1/messages` and a
socket line are written to the inbox in `ns.sqlite` first, as a platform's message always was,
and the bot reads them from there in order. A message taken in before a crash or a stop is
answered after the restart, and a bot that is being rebuilt (a changed persona, flow or model)
answers its waiting messages with the new version. What this changes for a client:

- a message can be refused before it is stored: a frame on a window or a socket, a status on a
  request (sections 1 and 4);
- `POST /v1/messages` takes an optional `message_id`, so a retry is answered once (section 4);
- a window or a socket that attaches to a session gets the replies nobody saw first (section 1).

**A verified web customer can have several conversations with one bot** (section 4.1): each
with its own log, flow and replies, started, listed and closed over `/v1/conversations`, and
named by an optional `conversation` field in the hello or the request. A client that leaves the
field out talks in the customer's default conversation, exactly as before.

---

## 0. Setting it up in a page

Everything below can be done in a form instead:

```sh
ns-app serve          # serves the bots, and the page on 127.0.0.1:7777 ([admin] listen)
ns-app admin-link     # prints the page's link, with its token
ns-app admin          # the page alone, with no bots behind it
```

The link carries a token kept in `.env` as `NS_ADMIN_TOKEN`, the same for serve's page and
`ns-app admin` and across restarts. Serve prints the link with its token only to a terminal; in a
log it prints the address, and `ns-app admin-link` prints the link. To change the token, remove
`NS_ADMIN_TOKEN` from `.env` and restart (an exported `NS_ADMIN_TOKEN` wins over the file).

**Treat the link as a password.** The page shows what customers wrote and what the bots keep
about them (their phone numbers in full, their facts), so the token guards personal data, not only
settings. It binds loopback only; nothing it reads is logged, and every answer it gives is marked
not to be cached. Rotate the token if the link was shared or pasted somewhere it should not be.

The places, each with its own address, so a reload or a pasted link stays put:

- **Bots** (`#/bots`, the home): each bot's state now, its conversations active in the last 30
  minutes and messages waiting, its model and what reaches it; add, rename or remove a bot. A bot
  (`#/bots/<id>/settings`, `/flows`, `/conversations`) has its **Settings** (every setting it may
  set for itself, over Shared's: `docs/settings.md`), its **Flows** with the test chat (a shared
  flow it runs is read-only there, with Copy into this bot), and its **Conversations**.
- **Conversations** (`#/conversations?bot=&channel=&active=`): across bots and channels, newest
  first, filtered by bot, channel and "active" (a message in the last 5, 30 or 120 minutes), read
  again every 10 seconds; a conversation (`#/conversation/<session>`) is its read-only transcript:
  what the customer and the bot said, and a note where a reply failed, never a tool's arguments.
- **Customers** (`#/customers?channel=&q=&active=`): who wrote, on which channel, to which bots,
  and when, newest first; `q` is the start of their id (a phone number, a Telegram id, a web
  user). A customer (`#/customer/<channel>/<subject>`) shows the facts the bots keep about them
  and their conversations. A customer is a channel and an id: one person on two channels is two
  customers, and there is no name, consent, import, export or erase yet.
- **Shared** (the bar's right end): the defaults every bot starts from, the process's own
  settings, the keys, the shared library and the shared flows (`docs/settings.md`).

Conversations and customers are read from the bots' store. `ns-app admin` opens it only when the
file is already there (it never makes one); without it those places say why.

Two rules it keeps, and they are the reason it is worth having rather than a
generic TOML editor:

- **A key never goes into the config.** The config names variables — that is
  what keeps a credential out of a file somebody commits — so the page writes
  *values* to a `.env` beside it and leaves the naming where it was. It adds
  `.env` to `.gitignore` the first time it runs.
- **A key never comes back out.** The page is told a variable's name, what
  the config uses it for, and whether it is set. Never the value.

It edits the files in place with their comments intact, and every save has to
parse as a config before it is written — so a mistake is a refusal on screen
rather than a process that will not start next time. It binds loopback only,
with no flag to say otherwise: it edits credentials and has no TLS. Forward a
port if you need it from elsewhere.

Changes land in the files, and a running `ns-app serve` applies them without a restart: a bot
added, changed or removed is rebuilt on its own while the others serve, and WhatsApp and
Telegram are reopened or updated (section 5). After each save the page says what was done:
"applied", "restarting" for a bot still finishing its turns, "refused" with the reason (a changed
bot that does not build keeps serving its old version), or "needs a restart: ..." naming the
shared sections that are read once at start (`[serve]`, `[auth]`, `[http]`, `[store]`, the
`[llm]` account, and others: `config.example.toml` lists them). Under `ns-app admin` a save says
"saved", and serve applies it when it runs. The bar at the top shows what runs now: each bot
running, restarting or refused, the sections waiting for a restart, and, when serve's start
failed in a way a save can fix, the error that keeps the bots from starting.

The rest of this section is the same setup done by hand, which is also what
the page writes.

## 0.1 A bot to try it with

A bot is a `[[bots]]` entry in `config.toml`, named for the id it is addressed by. This is the whole
of one:

```toml
# config.toml
[[bots]]
id = "acme"                      # letters, digits, - and _; unique ignoring case
persona_text = "You are Acme's support assistant. Be brief and concrete."
# persona = "support-brief"      # or a file from personas/; persona_text beats it
# flow = "booking"               # a flow from flows/
# modules = ["orders"]           # replaces [library] modules ([] means none)
# model = "mistral:mistral-small-latest"   # replaces [llm.emitter] model for this bot

[auth]
signing_key_envs = ["NS_SIGNING_KEY_ACME"]   # named, never held in the file
```

A field a bot leaves out takes the value `config.toml` has (`[persona] text`, `[library]`). Every
bot shares the rest of the file: one `[store]`, one `[llm]`, one `[auth]`. A bot's `model`
(`"model-id"` or `"provider:model-id"`) replaces `[llm.emitter] model` for that bot only; a prefix
naming another provider brings that provider's endpoint and key variable and drops the emitter's
reasoning, sampling and token-cap settings. The summarizer follows it unless `[llm.summarizer]
model` is set, and `NS_MODEL` still overrides every bot. The store's hosted encoder and the judge
stay on `config.toml`'s `[llm]` whatever a bot names. Each bot learns into its
own files, `learned.<id>.toml` and `evolution-ledger.<id>.json` beside the `[evolution]` paths. Every
session id starts with its bot (`<id>/web/...`, `<id>/whatsapp/...`, `<id>/shared/...` for a
shared-auth client, `<id>/cli/...` for the terminal), and each bot, one alone included, learns only
from its own sessions, the ones whose id starts with `<id>/`. The first bot alone runs the upkeep of
the shared store (fact fitness counted over every session, fact consolidation, session digests, the
embeddings backfill). Sessions stored before ids carried a bot (plain `cli`, a shared-auth client's
raw id) are mined by no bot. The terminal's `--session` (or `NS_SESSION`) names only the last
segment, so the default terminal session of bot `local` is `local/cli/cli`. `ns-app evolve --bot <id>` runs one bot's pass by hand (default: the first). With
no `[[bots]]` the process is one bot called `local`, built from `config.toml` alone.

**What bots share about a customer.** Under `serve`, a fact is stored under the session id without
its bot (`sales/web/u1` keeps its facts under `web/u1`), so every bot reads what another learned
about the same customer on the same channel: the returns bot finds the order number the sales bot
was told. Conversations stay apart: each bot's log, rolling summary and active flow belong to its
own session. The channel is part of the scope, so a web user and a WhatsApp customer never share
facts, nor do two customers. Forgetting is shared too: when one bot forgets a fact about a
customer, the other bots no longer see it either. The model's `forget_fact` soft-deletes one key;
`forget_all`, after the customer confirms, hard-deletes every fact stored for that customer, for
every bot, while each bot's own conversation log still holds what it was told. A flow hand-off's
`forget` does not run under `serve` yet: serve runs one flow per bot, and a hand-off needs a set of
two or more. Session digests are still written under `global`, which serve never
reads, so serve has no recall of earlier conversations yet. A web customer's second and later
conversations with one bot share the customer's facts but keep the details a flow collects to
themselves (section 4.1, "Which facts carry over").

One `[auth]` is one key set: under `auth = "jwt"` every bot is verified against the same keys, and a
token's `bot` claim names the bot it talks to. A bot with `web = false` is not in serve's web list, so no
web or TCP token reaches it (and `ns-app token` will not mint one); it is reached only by its
WhatsApp numbers. Under `auth = "shared"` exactly one bot may be a web bot.

and in the same `config.toml`, the two ways in the process opens:

```toml
[serve]
listen = "127.0.0.1:7375"
auth = "jwt"                     # the chat window presents a token and nothing else

[http]
listen = "127.0.0.1:8787"
origins = ["*"]                  # a page opened from a file has no origin
```

Then:

```sh
export NS_SIGNING_KEY_ACME="something long and random"
ns-app serve
TOKEN=$(ns-app token acme --subject martin)
```

Every bot's engine is built when `ns-app serve` starts, so a config
mistake shows at the start rather than at a customer's first message (the README's "Setting it
up" says when serve then exits and when it keeps the page up). Its sessions are `acme/web/martin`
and the like — the bot is the first segment, so two bots' sessions cannot
collide, and a token for one cannot name a session of the other.

To see it: serve the example page and open it against the endpoint.

```sh
cd crates/channel-http/examples && python -m http.server 8080
# then: http://127.0.0.1:8080/web-chat.html?ws=127.0.0.1:8787
```

Paste the token, and talk. (Opening the page straight off disk works too —
it falls back to `127.0.0.1:8787` — but serving it is closer to how it will
really be used, and avoids each browser's rules about what a `file://` page
may do.)

---

## 1. The wire, once

The socket and the WebSocket speak the same three objects, so one client
library serves both and changing transport is changing how you connect.

```jsonc
// first, from the client — the hello ("conversation" is optional, section 4.1)
{"token": "<credential>", "session": "<ignored unless auth = shared>", "conversation": "c3"}
// then, from the client, one per message
{"text": "when does my order ship?"}
// from the server, one per reply
{"session": "acme/web/u1", "text": "Tomorrow morning."}
```

**The session is the server's to decide, never the client's to claim.** Under
`auth = "jwt"` the session id is derived from the credential
(`<bot>/<channel>/<subject>`, the bot being the token's `bot` claim) and the `session` field is ignored. A client
cannot name itself into somebody else's conversation, and a second window
presenting the same credential *joins* the conversation rather than
displacing the first. Under `auth = "shared"`, which proves nothing, the client's
`session` field names only the last segment: the server makes it `<bot>/shared/<what it named>`,
so an anonymous client never lands in a verified `web` or `whatsapp` conversation.

A refused hello is closed with nothing explained — a caller that failed it
learns only that it failed. The log line says which refusal it was. The one exception is a
hello whose token was verified and whose `conversation` is not an open one of that customer:
that is told apart (section 4.1).

**A conversation.** Under `auth = "jwt"` the hello may add `"conversation": "c3"`, one of the
customer's own open conversations with that bot, and the window then holds the session
`<bot>/web/<subject>/c3`. Left out, or `""`, it is the customer's default conversation,
`<bot>/web/<subject>`. Starting, listing and closing conversations is HTTP only (section 4.1).

**A refused message.** A message the server will not take in is answered on that window or
socket alone, and the connection stays open:

```jsonc
{"session": "acme/web/u1", "code": 429, "error": "the bot is busy with this session's earlier messages; wait for a reply, then send it again"}
```

`code` is the status a request would get: `429` when the session already has 32 messages not
yet answered, or its web customer 64 over all their conversations with the bot (the `error`
says which), `500` when the message could not be stored. The frame has no `text`, so a client
that draws only `text` never shows it as a reply. The refused message was not stored and will not
be answered: send it again later.

**Replies nobody saw.** A reply that found no window or socket holding its session is kept.
When a window or a socket next attaches to that session, it gets those replies first, oldest
first, before anything new, and each only once: a second window gets nothing, and a reply
delivered live is never sent again. They are kept per conversation: attaching to `c2` replays
only `c2`'s. They come as plain reply frames, text only: buttons, lists
and forms are not drawn again. `POST /v1/messages` does not replay them.

### Buttons, lists and forms (with `[chat] elements = true`)

A reply may carry `elements` under its text: a choice to press, or a form
of typed fields. The field is left out when a reply has none, so a client
that ignores it reads exactly what it always did, and the text alone still
says everything (a text-only channel shows a choice as numbered lines, and
a typed "2" answers it).

```jsonc
// from the server: a choice (buttons up to three, a list past that, as the client likes)
{"session": "acme/web/u1", "text": "Shall I go on?",
 "elements": [{"id": "2-1", "kind": "choices",
               "options": [{"id": "continue", "label": "Continue"}, {"id": "not_now", "label": "Not now"}]}]}
// from the server: a form; input is text, email, date (YYYY-MM-DD), number or choice
{"session": "acme/web/u1", "text": "What is it about?",
 "elements": [{"id": "1-1", "kind": "form",
               "fields": [{"name": "order", "label": "Order number", "input": "text"},
                          {"name": "reason", "label": "Reason", "input": "choice",
                           "options": [{"id": "damaged", "label": "Damaged"}]}]}]}
// from the client: a press, and a form, each with the text the customer would read
{"text": "Continue", "answer": {"element": "2-1", "choice": "continue"}}
{"text": "Order number: ZR-1001", "answer": {"element": "1-1", "values": {"order": "ZR-1001"}}}
```

An answer names exactly one of `choice` and `values` (strings only); any
other shape is a malformed frame, ignored like one. The server checks every
answer against what it offered and is still open: one it will not take (too
late, an option it did not offer, a field it did not ask for) is read as the
`text` beside it. Draw every label with `textContent` or `value`, never as
HTML: labels come from the bot's flow files.

## 2. A desktop app, or anything with a socket

```
$ nc 127.0.0.1 7375
{"token":"eyJhbGci...","session":null}
{"text":"hello"}
{"session":"acme/web/u1","text":"Hello — how can I help?"}
```

One JSON object per line, UTF-8, `\n`-terminated, both ways. EOF ends the
connection. A line that is not one of those objects is ignored with a log
line, so one bad frame does not cost a conversation.

This is the oldest way in and it needs no HTTP endpoint: `[serve]` alone. The hello may name a
conversation (`{"token":"…","conversation":"c3"}`); one that is not open gets the line
`{"code":404,"error":"no such conversation"}` and then the connection closes. Starting one
needs `[http]` (section 4.1).

## 3. A custom web chat window

A browser cannot open a TCP socket, so a web widget upgrades instead. The
hello is the **first text frame**, under the same deadline the socket puts on
its first line.

```js
const ws = new WebSocket("wss://chat.example.com/chat");
ws.onopen = () => ws.send(JSON.stringify({ token: TOKEN }));
ws.onmessage = (e) => render(JSON.parse(e.data).text);
send.onclick = () => ws.send(JSON.stringify({ text: input.value }));
```

A complete page, with the reconnect and the close codes handled, is
`crates/channel-http/examples/web-chat.html` — under five hundred lines, elements and a
conversation picker included, meant to be read and thrown away rather than served from here.

**Where the token comes from.** Your own back end mints it: an
HS256 JWT signed with the key `[auth] signing_key_envs` names (one key set for every bot), `bot`
the id of the bot it talks to, `sub`
an opaque per-user subject (never an email address or a phone number), with
`iat` and `exp` set. An `iss` claim is ignored, and a token without `bot` is refused. The browser never holds the signing key. Close codes:
`4001` the hello was not accepted, `4004` the token was accepted but the conversation the
hello names is not an open one of that customer (section 4.1), `1009` a frame or message past
its bound, `1001` the shard is shutting down.

Before that back end exists — a test bot, a staging box, someone wanting
to see whether any of this works — `ns-app` will mint one:

```sh
ns-app token acme --subject martin --minutes 120
```

It reads the *current* signing key from the variable
`[auth] signing_key_envs` names, and prints the token and nothing else, so
`TOKEN=$(ns-app token acme)` is the whole of using it. It refuses a bot with
`web = false`, which `serve` accepts no token for, a process running
`auth = "shared"`, which verifies no token, and a subject the session id
cannot be made of. It is not part of the production path: there,
your site mints its own, in its own service, at the moment it knows which
of *its* users is on the page.

**Cross-origin.** `[http] origins` lists the browser origins allowed to open
a window or call the JSON route; `["*"]` is the right answer for a widget
embedded on customer sites whose domains this shard has never been told
about. The credential is what keeps a caller out — the origin list is what
stops a page elsewhere from quietly spending a visitor's token.

**Keepalive.** The server pings an open window every 25 seconds, inside the
sixty most proxies reap an idle connection after, so a quiet conversation is
not dropped between turns. A client that wants to notice a dead server sooner
can ping as well; this channel answers pongs.

## 4. One message, one reply

For a script, a cron job, or a back end putting its own UI in front of the
engine:

```
$ curl -s https://chat.example.com/v1/messages \
    -H "authorization: Bearer $TOKEN" \
    -d '{"text":"when does my order ship?"}'
{"session":"acme/web/u1","text":"Tomorrow morning."}
```

It is the same conversation as the window's, not a second kind: a reply also
reaches any chat window holding that session. A turn that outlasts
`[http] reply_timeout_ms` answers `504` with the session id: the message is
stored and will be answered, and its answer is in the log and on any window that is open.

**Retries.** The body may name the message with `message_id`, any string of 1 to 128 bytes with
no control characters, unique among this caller's messages:

```
$ curl -s https://chat.example.com/v1/messages \
    -H "authorization: Bearer $TOKEN" \
    -d '{"text":"when does my order ship?","message_id":"order-42-q1"}'
```

Sent again with the same id (a retry after a lost response, say), it is stored once and its turn
runs once:

- while the turn waits or runs, the retry waits with the first request and gets the same reply;
- once the turn has ended, the retry gets the saved reply at once, `200`, as text only (no
  `elements`);
- if the message was given up (its turn failed, or it waited too long), the retry gets `409`
  with the reason; send it again with a new `message_id` if it is still meant.

An id is kept per session, so equal ids sent on two sessions never meet, nor in two
conversations of one customer. Without `message_id`, every request is a new message.

The body may name one of the customer's conversations with `conversation` (`"c3"`), as a hello
may; left out or `""`, it is the default one (section 4.1). Other answers:

| status | when |
|---|---|
| `400` | a body that does not parse, an empty `text`, an `answer` of the wrong shape, or a `message_id` that is empty, over 128 bytes or holds a control character |
| `401` | no bearer token, or one the server does not accept; also a `conversation` named under the shared token |
| `404` | the token was accepted, and the `conversation` it names is not an open one of that customer (unknown, closed, another bot's, or not shaped like `c3`); body `{"error":"no such conversation"}`. Nothing was stored |
| `409` | the conversation was closed while the request waited; body `{"message_id", "error":"the conversation was closed; the message is stored and answered into its log"}`. Do not send it again |
| `429` | the session already has 32 messages not yet answered, or its web customer 64 over all their conversations with the bot; body `{"session", "error"}`, the `error` saying which. Nothing was stored: send it again after a reply |
| `500` | the message could not be stored |
| `503` | the bot takes no messages now (serve is stopping, or the bot was just removed) |

The body takes an `answer` beside `text`, and the response carries `elements`,
exactly as on the socket (section 1); an `answer` of any other shape is a
`400`.

## 4.1 Several conversations with one bot

A verified web customer (a JWT under `[serve] auth = "jwt"`) can talk to one bot in several
conversations at once: an order question in one, a return in another. Each has its own log,
rolling summary, flow position, waiting messages and missed replies. The token says who the
customer is; the server mints each conversation's id and keeps, in `ns.sqlite`, which customer
owns which, so a token reaches only its own customer's conversations with its own bot. A token
for `sales` never sees `returns`'s list.

- **The default conversation** is the one every customer always has, the session
  `<bot>/web/<subject>`. It has no id, is listed first, and cannot be closed. Leaving
  `conversation` out, or sending `""`, means it, so a client written before conversations
  existed talks in it unchanged.
- **Every other conversation** is `c1`, `c2`, … per customer and bot, in the order they were
  started, never reused (a closed one keeps its number). Its session is
  `<bot>/web/<subject>/c3`, and that is the `session` its replies carry.
- **The shared token has no conversations.** Under `auth = "shared"` the routes below answer
  `403`, and a hello or a request naming a conversation is the flat refusal (`4001`, `401`, a
  closed socket). To try conversations on a development box, mint a token with `ns-app token`.

### Listing, starting and closing

The three routes are on `[http] listen`, with the token as `authorization: Bearer <token>`, and
are served by `ns-app serve` whenever `[http]` is open. A socket-only client (no `[http]`) can
attach to a conversation but not start one.

| request | answer |
|---|---|
| `GET /v1/conversations` | `200 {"conversations": [...]}`: the default first, then the open ones, the most recently active first. Closed ones are not listed |
| `POST /v1/conversations`, body `{"title": "Order 1001"}` or `{}` | `201` the new conversation; `409 {"error", "cap"}` at a cap; `400 {"error"}` for a bad title or body |
| `POST /v1/conversations/<id>/close` | `204`; `404` for an id that is unknown, already closed, or the default |

Every route answers `401` with no token or one the server does not accept, `403` to any token
but a verified web customer's (the shared token included), and `503` when the bot takes no
messages now (serve is stopping, or the bot was just removed). A server bound without the
registry answers `404`.

```
$ curl -s https://chat.example.com/v1/conversations -H "authorization: Bearer $TOKEN" \
    -d '{"title":"Return of order 1001"}'
{"conversation":"c2","session":"acme/web/martin/c2","title":"Return of order 1001",
 "created":1765300000000,"last_activity":1765300000000,"state":"open"}

$ curl -s https://chat.example.com/v1/conversations -H "authorization: Bearer $TOKEN"
{"conversations":[
  {"conversation":null,"session":"acme/web/martin","title":null,"created":null,"last_activity":1765299000000,"state":"open"},
  {"conversation":"c2","session":"acme/web/martin/c2","title":"Return of order 1001","created":1765300000000,"last_activity":1765300000000,"state":"open"}]}
```

A conversation's fields: `conversation` its id (`null` for the default), `session` the session
its replies carry, `title` (`null` when none was given), `created` when it was started (unix
milliseconds; `null` for the default), `last_activity` the time of its last logged event, else
`created` (`null` for a default conversation with nothing logged yet), and `state`, `"open"`.

**Titles** are optional and given at the start only; there is no rename. A title is trimmed and
may have at most 100 characters; one that holds a control character, a newline included, is a
`400`. An empty or blank title is no title. A title is the client's own text: draw it with
`textContent`, never as HTML.

### Attaching to one

The window's hello, the socket's hello and the body of `POST /v1/messages` take
`"conversation": "c3"`. A conversation that is not an open one of the token's customer with
the token's bot (unknown, closed, another bot's, or not shaped like `c3`) is refused apart from
every other refusal, and only once the token was verified:

| way in | answer |
|---|---|
| window | closed with code `4004` |
| socket | the line `{"code":404,"error":"no such conversation"}`, then the close |
| `POST /v1/messages` | `404 {"error":"no such conversation"}` |

A token that is not accepted still gets the flat refusal (`4001`, `401`, a closed socket), so
a client can tell a closed conversation from a dead token, and nobody without a genuine token
learns anything.

### Closing one

Closing keeps the conversation's log, facts and number; it only ends it:

- Every window and socket holding it ends at once. A window's connection simply ends, with no
  close frame (a browser reports `1006`); a client that reconnects to the same conversation
  then gets `4004`, and should go back to the list or the default conversation.
- A message sent on such a window in the moment before it ended closes it with `4004` (a socket:
  the 404 line, then the close), and a request taken in after the close answers `404`; neither
  was stored.
- Messages already taken in still run, and their replies go into the conversation's log, to no
  window. A `POST /v1/messages` whose message was stored and whose conversation is closed while
  it waits answers `409` with its `message_id` (section 4): it is answered into the log, so do
  not send it again.
- A closed conversation cannot be opened again; start a new one.

### Limits

| limit | when it is reached |
|---|---|
| 20 open conversations per customer per bot (the default one not counted, closed ones not counted) | `POST /v1/conversations` answers `409 {"error":"20 conversations are open already; close one first","cap":20}` |
| 10 000 conversations ever started per customer per bot, a sanity bound | `409`, with the same shape |
| 32 unanswered messages per conversation | `429`, the session's sentence (sections 1 and 4) |
| 64 unanswered messages per customer over all their conversations with the bot, the default included | `429`, the customer's sentence |
| one running turn per customer per bot | nothing is refused: the customer's other conversations wait their turn, so one customer never holds more than one of the bot's turn slots |

### Which facts carry over

A new conversation knows the customer but not the topic of the last one:

- **The customer's facts are shared** by all their conversations, and, as before, by every
  bot: who they are, their name, email and phone, their preferences, anything they told the bot
  about themselves. These are the keys under `customer.` or `user.`, and every key no flow of
  this bot asks for as a detail. They are filed under `web/<subject>`.
- **The details a flow collects stay in their conversation**: a key a flow of this bot asks for
  as a detail, unless it is under `customer.` or `user.` (in the sample flows `order.number`,
  `pickup.date`, `return.reason`, `return.resolution`). In conversation `c3` of bot `sales` they
  are filed under `web/<subject>/sales/c3`; in the default conversation under `web/<subject>`,
  as before. So a new conversation asks for the order number again, and offers the details form
  for it, while the email it already knows; going back to the first conversation, its order
  number is still there.
- "Forget everything about me" (`forget_all`) in a conversation deletes both: that
  conversation's details and the customer's facts. The details held by the customer's other
  conversations stay in them (forgetting from the default conversation deletes the customer's
  facts and the default's details, which share one scope).

Two limits: which keys are details is read from this bot's own flows, so a key only another
bot's flow collects is a customer fact here; and a flow edit that turns a key into a detail, or
back, leaves the values already stored where they were written.

## 5. A platform, over webhooks

Webhooks are the right shape here and not a second-best one. A platform does
not hold a connection open: it posts when its user says something, wants
`200` in milliseconds, and expects the reply as a call to its own API some
seconds later. Three things follow, and each is handled at the edge:

1. **The sender's id is not a credential.** Anyone can write a phone number
   into a JSON body. What is verified is the HMAC-SHA256 over the **raw**
   bytes — before the body is parsed, because a body that has been through a
   JSON round trip will not hash. It is made with the account's one app
   secret. The bot is then taken from the business number id *inside that
   verified payload*, never from a header, a query
   parameter or anything the sender chose.
2. **A retry must not run the turn twice, and a restart must not lose a
   message.** Platforms retry anything they did not get a `200` for (Meta, for
   up to seven days) and may batch several messages into one delivery. Every
   message is stored in the store's inbox (`ns.sqlite`) before the `200`, so
   a redelivery is recognised by its message id, also after a restart. A
   batch is sorted by platform timestamp before it is stored. One pump per
   bot takes the messages from the inbox to the bot's queue, in order.
3. **There is no socket to reply on.** The way back is a task holding a hub
   sink and calling the platform's API with the access token as it is at that
   moment, retried three times and then logged.

### WhatsApp, end to end

```toml
# config.toml — the endpoint is the process's
[http]
listen = "127.0.0.1:8787"
whatsapp_verify_token_env = "NS_WA_VERIFY_TOKEN"

# the account's secrets, one [whatsapp] for every bot; with [[bots]],
# phone_number_id is left out (startup refuses it there)
[whatsapp]
access_token_env = "NS_WA_TOKEN"
app_secret_env   = "NS_WA_SECRET"

# each business number belongs to the bot that lists it
[[bots]]
id = "sales"
whatsapp_numbers = ["123456789012345"]

[[bots]]
id = "returns"
web = false                     # WhatsApp only: no web or TCP token names it
whatsapp_numbers = ["123456789012346"]
```

With no `[[bots]]`, `[whatsapp] phone_number_id` is the number of the one bot `local`, as before.

Until the account is finished — a secret or the verification token unset, no
`whatsapp_verify_token_env` — `ns-app serve` still starts: every other way in serves, the
webhook stays closed, and the start says what is missing. Before Meta has verified the webhook
it delivers nothing, so nothing is lost meanwhile. An account Meta already delivers to is
different: while the webhook is closed each delivery is refused with 404, logged the first time
and then counted once a minute; Meta retries for a limited time and then drops it. Finish the
setup promptly. A number two bots claim, or numbers with no `[whatsapp]` section, still stop the
start. Without `[http] listen` there is no endpoint at all.

**Changes without a restart.** A running `ns-app serve` watches the folder it was started in:
`config.toml`, `.env`, `bots/` and the library. A save through its settings page takes the same
path. When one changes, it reads them again about a third of a second later, rebuilds any bot
whose settings changed, and opens, closes or updates the webhook to match:

- a verification token, secret or access token set, changed or removed in `.env`;
- the `[whatsapp]` account, or `whatsapp_verify_token_env`, changed in `config.toml`;
- a number added to a bot, moved to another bot, or taken away (the last number taken away
  closes the webhook).

A conversation that is already open sends its next reply with the new access token. Each change
is logged, without any key's value. A shared section that is read once at start (`[serve]`,
`[http]` apart from the two keys above, `[store]`, ...) is not applied: serve logs one line
naming it, "... needs a restart". A file that does not load (half saved, or a number claimed
twice) is not applied; serve keeps what it has and logs the reason once. Two
limits:

- A variable exported before serve started wins over `.env` and is never read again; serve
  names such WhatsApp variables when it starts. Under systemd's `EnvironmentFile=` every
  variable is exported, so a key change there needs a restart.
- A number listed under a bot this process does not run (one refused because it does not build)
  is left out and logged, until the bot runs.

Serve logs `watching <folder>` when it starts. File changes are not reported on some network
and container mounts; there a change is applied only by a restart, and a restart always
applies everything.

Point Meta at `https://<your host>/hooks/whatsapp`. It will `GET` it once
with `hub.challenge`, which is answered only if `hub.verify_token` matches;
after that it `POST`s deliveries signed with the app secret.

Bots on one endpoint are separated by the business number inside the signed
payload: each number reaches the bot that lists it, and a number two bots
list is refused at startup, naming both.

**A customer is their WhatsApp user id.** Meta gives every customer a business-scoped user id
(`from_user_id`, for example `CZ.13491208655302741918`) and sends it with every message, even
when it leaves the phone number out. The session is `<bot>/whatsapp/<that id>`, and facts are
filed under `whatsapp/<that id>`, so a customer writing to the sales number and to the returns
number is one customer, and the two bots share what they learned about them. Only when a
delivery carries no such id is the number the customer. A message with neither is skipped and
logged, and the rest of its delivery is taken. The number, when Meta sends it, is kept beside the
message in the inbox, and a reply goes to it; with no number the reply goes to the id. Log lines
show a number or an id only by its last four characters.

**Nothing a customer sends is lost.** A message is in the inbox before Meta gets its `200`. If
serve stops before the bot answered, the message is answered after the restart. If it stops
after the bot answered but before the reply reached Meta, the saved reply is sent after the
restart and the turn is not run again. One limit: a reply sent again this way is its text only,
so choices it drew as numbered lines are not drawn again. A turn that had already acted (a tool
ran) but saved no reply is not run again; serve logs it. Answered messages are deleted from the
inbox after seven days. A message whose turn failed three times, or that waited more than 24
hours, is given up, kept and logged. `[http] seen_path`, the file older versions kept answered
ids in, is read once into an empty inbox when serve starts, and can be deleted after that.

**The send window.** Meta allows free-form business messages only inside a
window after the customer's last message (24 hours at the time of writing);
outside it a pre-approved template is required. Every reply sent here answers
a message that just arrived, so it is inside the window by construction.
Anything proactive — a follow-up, a nudge, a scheduled message — is not, and
needs the template API before it is built.

### Telegram, end to end

Each bot is its own Telegram bot: make one with BotFather and keep its token. Serve tells
Telegram where to deliver, so there is nothing to set in Telegram by hand.

```toml
# config.toml
[http]
listen = "127.0.0.1:8787"
public_url = "https://bot.example.com"   # where Telegram reaches this process, behind the TLS proxy

[[bots]]
id = "sales"
telegram_token_env = "NS_TG_SALES"       # one Telegram bot per bot

[[bots]]
id = "returns"
telegram_token_env = "NS_TG_RETURNS"

# [telegram]
# api_base = "https://api.telegram.org"  # only for a local Bot API server
# token_env = "NS_TG"                    # with no [[bots]]: the bot local's token
```

```
# .env (or the Keys tab)
NS_TG_SALES="123456:AA..."
NS_TG_RETURNS="654321:BB..."
```

- **Where it delivers.** Serve calls `setWebhook` for every bot with
  `<public_url>/hooks/telegram`, at start and whenever a token or the address changes.
  Telegram delivers only over HTTPS and to port 443, 80, 88 or 8443. Without `public_url`, or
  with another port, Telegram stays closed and serve says why. A failed call is tried again
  after 5, 15 and 40 seconds; after that, saving `config.toml` or `.env` tries again.
- **Which bot a delivery is for.** Telegram puts no bot in its payload. Each bot's webhook is
  set with its own secret, derived from its token, and Telegram sends it back in
  `X-Telegram-Bot-Api-Secret-Token`. That header picks the bot, compared against every bot in
  constant time. A delivery without it, or with a secret no bot has, gets `403` and is not
  read.
- **What is a message.** A text message in a private chat. Groups, channels, edits, photos and
  stickers are skipped with a log line and answered `200`, so Telegram does not send them
  again. The customer is the chat id, the session `<bot>/telegram/<chat id>`, and a message is
  recognised again by `<bot>:<chat id>:<message_id>`. Telegram's `update_id` is not used,
  because it can restart.
- **Replies.** `sendMessage` with the token as it is at that moment. A reply longer than 4096
  characters goes out as several messages, split at a line break or a space. A `429` waits the
  `retry_after` Telegram asks for, at most 30 seconds. Buttons and lists go out as their text.
- **Changes without a restart.** A token written, rotated or removed in `.env`, a bot's
  `telegram_token_env`, `public_url` and `api_base` are all applied by a running serve:
  - **A rotated token:** the next reply uses it. Serve calls `deleteWebhook` with the old
    token, then `setWebhook` with the new one.
  - **A removed token:** that bot's deliveries get `404`, and Telegram is told to stop.

  Two bots naming one variable, or two variables holding one token, are refused: one Telegram
  bot would answer as both.
- **Nothing is lost** in the same way as WhatsApp: the message is in the inbox before
  Telegram gets its `200`.

### Another platform

One `impl Platform` is the whole of it: `accept` (verify over raw bytes, then
read the messages and the bot out of the verified payload), `reply` (the
API call), and optionally `verification` for a platform that does a
challenge handshake first. `crates/channel-http/src/whatsapp.rs` is the
worked example; the trait is in `platform.rs`. A new adapter needs no change
to the engine, the hub, or any other channel.

## 6. Configuration, in one place

```toml
[serve]                       # the socket, as before
listen = "127.0.0.1:7375"
auth = "jwt"                  # "shared" is loopback-only development
token_env = "NS_SERVE_TOKEN"
max_connections = 8

[http]                        # the HTTP endpoint; empty listen = not opened
listen = "127.0.0.1:8787"
allow_remote = false
max_connections = 256
hello_timeout_ms = 5000
reply_timeout_ms = 120000
max_body_bytes = 262144
origins = ["https://shop.example"]   # or ["*"]
whatsapp_verify_token_env = "NS_WA_VERIFY_TOKEN"
public_url = "https://bot.example.com"   # Telegram is told to deliver here; empty = Telegram closed

[telegram]                    # optional: the Bot API's address, and local's token with no [[bots]]
api_base = "https://api.telegram.org"

[auth]                        # shared by every [[bots]] entry
signing_key_envs = ["NS_SIGNING_KEY_ACME"]
iat_floor = 0

[admin]                       # the settings page inside serve; loopback only
listen = "127.0.0.1:7777"
```

`[serve]`, `[http]`, `[admin]` and `[models]` belong to the process, and a `[[bots]]` entry cannot set them
(or any other shared section): an unknown key in a bot is refused by name at startup, because one
port belongs to the process however many bots arrive on it.

## 7. What is deliberately not here

- **TLS.** Terminate it in front — a reverse proxy, or the platform's own
  tunnel. A non-loopback bind is refused unless `allow_remote` says it was
  meant, and a credential scheme that proves nothing (`auth = "shared"`) is
  refused off loopback whatever else is configured.
- **A UI.** The example page is an example.
- **Sessions of the channel's own.** Who a caller is belongs to
  `ns-identity`; a channel knows only that something turned a hello, a bearer
  token or a signature into an identity.
