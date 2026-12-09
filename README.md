# ns-engine

A Rust workspace for an agent that emits **actions**, not prose. A language
model proposes structured actions against a declared schema; a deterministic
engine validates, guards, stages and executes them; the reply is written from
the trace of what actually happened and checked against it. The model never
gets to say that something was done — the trace does.

One of the action families is **pointer control**: moving the mouse, clicking,
typing and reading the UI tree of *another machine*, over an authenticated
socket, behind two independent confirmation gates.

```
crates/core           actions, events, values, validation, learned rules
crates/engine         the turn loop: emit → validate → guard → execute → reply
crates/llm            provider-agnostic chat client: the turn model and the summarizer
crates/memory-sqlite  the event log and an FTS5 index over it
crates/provenance     where a fact came from
crates/evolution      the self-improvement pass: mine → propose → gate → apply
crates/channel-cli    a REPL channel, generic over reader/writer
crates/channel-hub    one queue per bot, one set of windows per session
crates/channel-tcp    the socket: one JSON object per line
crates/channel-http   web chat windows, one-shot requests, platform webhooks
crates/identity       who a caller is, per channel, before anything downstream
crates/components-std time, HTTP and pointer tools
crates/pointer        remote pointer, keyboard, clipboard and UI reading
app                   ns-app: wires a config file into a running harness
```

## The turn loop

The engine is the part that must not be clever. Each turn:

1. The **emitter** model receives the persona, the working-memory window, the
   relevant facts and the action schema, and returns actions as JSON.
2. Every action is **validated** against its schema, then run past the guards
   and the learned rules.
3. Anything irreversible is **staged**: the engine answers with a synthetic
   `confirm_pending` action that is valid for exactly one turn. Nothing with a
   side effect happens without a confirmation crossing the loop.
4. Surviving actions execute; each outcome is appended to the log.
5. The loop ends when the model answers instead of acting. Every call is
   offered both, on every tier, so the turn is over when the model says it is
   — and the text it wrote is the reply, checked against the trace for
   numbers and names that appear nowhere in its material and flagged in the
   log when it finds them.

There were two models here until 2026-09-14: one to choose the actions and a
second to narrate what happened. The second was already skipped on chat
turns, and what it bought elsewhere was a reading of the trace by a model
that had not chosen the actions — worth a request on a long task, dead weight
on a short one. It is one call now. The grounding, echo and citation checks
still run against the same material; what went with the second model is the
ability to *rewrite* a flagged draft, which only ever fired for a model too
weak to be trusted with the first one.

Working memory keeps the last few turns verbatim, pins user facts, and folds
everything older into a rolling summary. `recall` searches the whole log.

## Mouse control — the `pointer` crate

The design rule: **every decision that can be got wrong is made on this side.**
Which screen, which pixel, what a normalized coordinate means, how a gesture
decomposes into steps — all of it is resolved here, in code that runs and is
tested on a machine with no display server. The agent on the target machine
receives absolute physical pixels and replays them.

That makes a second operating system cheap. A new agent implements one trait
— `Platform`, eight required methods over the OS injection API — and inherits
every coordinate rule already proven here. See `docs/pointer-work-split.md`
for exactly who owns what, and `docs/pointer-protocol.md` for the wire format.

What ships:

- **`nspointer` (library)** — geometry, motion synthesis, gestures, the RPC
  client, a mock pointer, and `ui::compress`, which turns a raw accessibility
  tree into text a model can read (a real tree is ~73% off-screen; that part
  is dropped on arrival).
- **`ns-pointerd`-side `agent`** — the accept loop, machine-wide limits, and
  the local-override brake.
- **`ns-pointer` (CLI)** — drive an agent from a shell.
- **`ns-pointer-mcp`** — a hand-rolled JSON-RPC-over-stdio MCP server exposing
  12 tools to any MCP client. Coordinates are absolute by default, with one
  optional `screen` argument rather than two schemas.
- **the ns-app path** — a `[pointer]` section registers `pointer_click`,
  `pointer_type`, `pointer_ui_read` and the rest as ordinary harness actions,
  staged behind the same confirmation flow as everything else.

### Two gates, cooperating

The MCP gate is **advisory**: it is a property of one client session, and a raw
socket can ignore it. The machine's own gate is not. Both are reported, so a
refusal can say which one is closed:

- the **agent** arms once per session (`Confirm::FirstAction` by default) and
  names the action in its refusal;
- the **local override** — a low-level input hook on the target machine — is a
  physical brake. `local_hook_ok` defaults to *false*, because an agent that
  has not said it installed a hook is assumed not to have one, and a dead brake
  looks exactly like a quiet user.

Arming state reaches `hello`, `screens_list`, the MCP `initialize`
instructions and the CLI, so a caller hears that the first click will be
refused instead of finding out from the refusal.

## Running it

```sh
cargo build --workspace
cargo test  --workspace          # 907 tests, no network required

cp config.example.toml config.toml
cargo run -p ns-app -- providers # which providers exist, which keys are set
cargo run -p ns-app              # the REPL
cargo run -p ns-app -- evolve --dry-run
```

API keys never live in the config file. A provider names the *environment
variable* that holds its key (`api_key_env`), and the same pattern covers the
pointer token (`token_env`). Presets ship for openrouter, ollama,
lmstudio, llamacpp, openai and groq; anything speaking OpenAI-style
`POST {base_url}/v1/chat/completions` with function tools works by spelling
out `base_url`. `NS_PROVIDER` / `NS_MODEL` override for a single run.
`docs/providers.md` has the full guide.

To drive a desktop, uncomment `[pointer]` in `config.toml`, point `addr` at a
machine running the agent (started with `allow_remote` for a non-loopback
bind), and export the token. `NS_POINTER_ADDR` overrides the address.

## Setting it up

```sh
ns-app serve        # the bots, and the settings page on 127.0.0.1:7777
ns-app admin-link   # prints the page's link, with its token
ns-app admin        # the page alone, with no bots behind it
```

`ns-app serve` opens the settings page first, on `[admin] listen` (loopback only; default
`127.0.0.1:7777`), then starts the bots. The page's token is kept in `.env` as
`NS_ADMIN_TOKEN`, minted the first time it is needed; the same link works for serve's page and
for `ns-app admin`, and after a restart. The start line prints the link with its token only when
standard output is a terminal; otherwise it prints the address, and `ns-app admin-link` prints the
link. To change the token, remove `NS_ADMIN_TOKEN` from `.env` and restart.

A save on the page, or a hand edit of the files, is applied by a running serve without a
restart: a bot added, changed or removed is rebuilt on its own while the other bots serve, and a
rebuild that fails leaves the old version serving. The page says what each save did (applied,
restarting, refused and why, or which shared sections need a restart) and shows what runs now.
`config.example.toml` lists the sections that need a restart.

When the config does not load at start, or a bot does not build:

- started from a terminal, or with `--keep-up`: serve keeps the page up. With a config that does
  not load, no bot starts, and a save on the page that fixes it starts them, as does a fix made
  in `config.toml` or `.env` by hand. A bot that does not build is refused by name and the other bots
  serve.
- started without a terminal (a service), or with `--strict`: serve prints the error and exits 1,
  as it always has, so the supervisor sees it.

When `[admin] listen` is taken (an `ns-app admin` holds it), serve says so in one line and serves
the bots without the page. At start serve also prints `inbox: N messages were taken but not
finished before the last stop; they wait again` when the last stop left messages unanswered; they
are answered after the start.

Provider and models, the listen addresses, and the credentials the process
needs. It edits `config.toml` in place with its comments intact, and refuses
any save that would not load — so a mistake is a message on screen rather
than a process that will not start. The bots it runs are `[[bots]]` entries
in `config.toml`: the page opens on **Bots**, which adds them, renames them (a
display name; the id never changes) and removes them; each bot has its own
settings over **Shared**'s (`docs/settings.md`), its flows and its
conversations. **Conversations** and **Customers** show, read-only, what
customers wrote and what the bots keep about them, so the page's link is a
password (`docs/connecting-clients.md`, section 0).

The page links to a second one, **Flows**: an editor for the flows kept in
`flows/<id>/<version>.json` beside the config, or a bot's own in
`bots/<id>/flows/`. A flow narrows which of a bot's tools the model is offered
and names the details it still has to collect. A bot runs the one it names, its
default flow — `flow = "<id>"` in its entry, or `[library] flow` — marked in the
editor, where "make default" changes it. A save is always a new version file, and a
running `ns-app serve` rebuilds the bots that run it. `docs/flows-spec.md` is the
reference.

Keys are the part worth knowing about. The config never holds one: it names
an environment variable, and that is what keeps a credential out of a file
somebody commits. The page keeps that rule — it writes *values* to a
gitignored `.env` beside the config, and never sends one back to the browser,
only whether each variable is set.

## Connecting things to it

`ns-app serve` hosts all your bots in one process, and each can be reached
four ways at once — a raw socket, a browser's WebSocket, a one-shot HTTP
request, and a platform's signed webhook:

| way in | who it is for | reply arrives |
|---|---|---|
| TCP, one JSON object per line | desktop apps, scripts | on the same socket |
| `GET /chat`, upgraded | a custom web chat window | on the same socket |
| `POST /v1/messages` | `curl`, a cron job, another back end | in the response |
| `POST /hooks/<platform>` | WhatsApp, and platforms shaped like it | as a call to the platform's API |

They are four envelopes, not four conversations. A customer with a tab open,
that customer's desktop app and that customer on WhatsApp share one session,
one engine and one log; the engine has no field with which to ask which is
which. The socket and the WebSocket speak the same three JSON objects, so one
client library serves both. A verified web customer can also hold several
conversations with one bot, started, listed and closed over `/v1/conversations`
and named by an optional `conversation` in the hello; the customer's facts carry
over between them, the details a flow collects do not.

`docs/connecting-clients.md` is the guide, with a worked client of each kind in
`crates/channel-http/examples/` — a complete chat page with a conversation
picker, a desktop client, and
the `[serve]`/`[http]`/`[whatsapp]` config they need.

## Docs

| | |
|---|---|
| `docs/pointer-protocol.md` | the wire contract, for whoever writes an agent |
| `docs/pointer-work-split.md` | which half implements what, and why |
| `docs/windows-handoff.md` | notes to and from the Windows agent maintainer |
| `docs/providers.md` | swapping the model, per role or per run |
| `docs/connecting-clients.md` | every way in: sockets, web chat windows, webhooks |
| `docs/plans/` | plans, specs and design notes; `docs/plans/README.md` is the index of open ones |
| `docs/research/` | the literature the design leans on |

## License

Not yet licensed — all rights reserved.
