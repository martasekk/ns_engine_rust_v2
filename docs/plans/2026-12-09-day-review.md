| F10 | B | S8 | `d274dfa` | New port method `Inbox::unseen_row`, new `SinkHandle::retry_answered` (settles through `replayed`); called at both answer sites of `POST /v1/messages`. The first plan would have changed existing assertions, so it took the new method instead. 5 tests. A narrow race remains: a window that already claimed the row still replays it || F9 | B | S9, S10 | `6ffaf5c` | Two hub tests of the resend after a crash (mutation-checked); missed-reply reports counted per session, an entry only while a read is in flight. 4 tests || F8 | B | S5 | `9ab3850` | `after_append` rebuilds the contact row from its sessions (2.9 ms per append at 1000 sessions, release); `add_to_contact` deleted. **For the owner:** `every_page_read_searches_an_index` still checks two queries `append` no longer runs (kept as test-only constants rather than edit the test). A bad `bots` cell still fails a Customers list read until that customer's next turn || F7 | B | S6, S7 | `4c3bb0f` | `customer_scope` and its own test deleted; `MAILBOX_DEPTH` 32, tied to `UNFINISHED_CAP` by comments and a test. **Found:** WhatsApp and Telegram rows have no per-session cap (stored by `receive`, not `receive_capped`), so one platform chat with over 32 waiting messages can still stall its bot (`shortcut:` comment in `dispatch.rs`) || F6 | B | M2 | `bd173c7` | `Engine` keeps the store as given; the idle pass consolidates over it. The only store-wide use outside a turn. 1 test, fails with the old line || F5 | A | S2, S3, S4 | `ee4db06` | `/api/state` sends the key a bot's own provider resolves to, and the picker says "its provider's"; `NS_ADMIN_TOKEN` refused as any key variable, Shared's or a bot's, and left out of Shared's picker; the paste-isolation test. 5 Rust and 2 `node --test` cases. **Not done:** the nice-to-have "a reused paste name that is exported": under `ns-app admin` every `.env` value counts as set (the same cause as the Keys screen calling them all "exported"), so it would make every re-paste a new `_2` name; the app has to tell the page which names were really exported || F4 | A | S1 | `aa2e582` | The test chat builds a bot's config with `bot_app`; `apply_bot_model` deleted. 3 tests. **For the owner:** `ns-admin` now depends on the workspace's `toml` (already in the lockfile; the page plan said no new dependency) || F3 | A | M4 | `0a587a1` | A bot whose own `base_url` is a known preset's endpoint takes that preset's key (`MISTRAL_API_KEY`); an endpoint no preset knows, with no key the bot names, is refused at load naming the field; key-less local presets load. The first build refused the preset case too and broke `every_bot_override_path_changes_the_bot`, so it was redone without touching that test. 7 tests. The page's saves go through `would_start`, so the refusal shows there (read, not clicked) || F2 | A | M3 | `f6ae9b3` | On the same account a role on the emitter's endpoint takes the bot's key; a role Shared puts on an endpoint of its own keeps that endpoint and the key Shared resolves for it; Shared's `[llm.emitter] base_url` is kept too. 4 tests. Untested side effect: a Shared summarizer with its own `provider:` prefix under a key-only bot used to be refused and now loads on that provider's key || F1 | A | M1 | `72e1693` | `secrets::try_read` (not found reads empty, anything else an error); the token mint, `set_in_file` and `remove` refuse naming the file and leave it byte for byte; serve's loaders warn on stderr and load nothing from it. `TokenError::Read`. 4 tests. **Not done:** the lenient re-read `current()` stays silent on an unreadable file (nothing is written, so nothing is lost) |# Review of 9 Dec's work on `one-process` (independent, read-only)

Four reviews on 9 Dec, by agents that did not write the code, at `7cdcb7a`-`c92840d`: the page plan
(`2026-12-09-page.md`), and the code of the one-process, conversations and page plans. None ran a
build. Every must-fix below was read in the code by the session that ordered the reviews and holds
as described. **Nothing here is fixed yet; it waits for the owner's go-ahead.**

## Must-fix before the merge

| # | Plan | Where | What |
|---|---|---|---|
| M1 | one-process | `settings/src/secrets.rs:80` `read`, `admin/src/token.rs:67` | `read` returns an empty map on any read error, not only "no file". A `.env` that is not UTF-8 (PowerShell 5.1's `Set-Content` writes the ANSI code page) reads as empty, and serve's start mints the page token and writes `.env` back holding only `NS_ADMIN_TOKEN`: every key is gone. `set_in_file` and `remove` share the reader. Fix: `read` returns a `Result` ("not found" is empty, anything else an error) and nothing writes over a file it could not read |
| M2 | conversations | `engine/src/dispatch.rs:600`, `engine/src/turn/mod.rs:115` | The idle learning pass runs fact consolidation over `parts.memory`, which K8 wrapped in `ConversationFacts` (a per-turn view mixing a conversation's facts with the customer's). Merging squash-equal keys (`order.number`, `order_number`) can forget one in the wrong scope: a customer's fact for every bot, or a conversation's mid-flow. Needs evolution on and a turn in that conversation since start. Fix: keep the unwrapped store on `Engine` and pass it to the consolidator; one test |
| M3 | page | `settings/src/bots.rs:689` `account_rule` | A bot that sets only its own key (Q9: keeps Shared's provider, model and shape) loses Shared's role-level `base_url`: a summarizer Shared points at a local model goes to `[llm]`'s provider (customer text to a cloud provider) on the pasted key. Fix: drop a role's `base_url` only when the account differs; a key-only test whose Shared has a role `base_url` |
| M4 | page | `settings/src/bots.rs:832` `check_bot_resolves`, `config.rs:1551` | A bot given its own endpoint and no key of its own sends Shared's key, or `OPENROUTER_API_KEY`, to that endpoint (own `llm.base_url`: falls to the default; own `llm.summarizer.base_url` alone: Shared's `[llm] api_key_env`). Fix: refuse at load a role whose endpoint is not Shared's while its key is Shared's or the default and the entry does not name it; one test per case |
| M5 | page | the plan's "Browser check" row | Nothing of the page has run under `ns-app serve`: saves, rebuilds, Set for this bot, Reset to shared, a pasted key, live badges. The owner's manual checks (in the page plan, after its progress table) |

## Should-fix

- **S1, page, the test chat ignores a bot's own settings** (`admin/src/try_chat.rs:300`): it lays only `model` over Shared with `apply_bot_model`, so a bot on its own provider is tried on Shared's provider and key. Plan 3b said `bot_app`. Fix: `bot_app` there, delete `apply_bot_model` (about -30 lines). Two reviews.
- **S2, page, the key picker names Shared's key** for a bot whose own provider resolves to another (`admin/src/lib.rs:736`, `:819`): take the resolved name from the bot's loaded config. Two reviews.
- **S3, page, `NS_ADMIN_TOKEN` may be saved as a provider key** on Shared (`save_settings`): refuse it as the value of any `*_env` field, as `refuse_the_page_token` does for the vault.
- **S4, page, no test that a paste never overwrites a variable another bot names** (`admin/src/lib.rs:1292`).
- **S5, page, an unreadable `contact_activity.bots` cell fails every later turn of that customer** (`memory-sqlite/src/activity.rs:467`): rebuild the contact row from its sessions instead of parsing the stored JSON.
- **S6, conversations, delete `nscore::customer_scope`** (stale, unused, wrong for serve's scopes; about -35 lines).
- **S7, conversations, one session's full mailbox stalls the whole bot** (`engine/src/dispatch.rs:51` `MAILBOX_DEPTH = 16` < `UNFINISHED_CAP = 32`; existed before, K9 makes it last longer): `MAILBOX_DEPTH = 32` tied to the cap by a comment.
- **S8, one-process, a retried `POST /v1/messages` and a later window both get one saved reply** (`channel-http/src/messages.rs:96`): settle the row delivered on the retry; needs a port change (owner).
- **S9, one-process, no hub-level test of the session pump's resend after a crash** (`channel-hub/src/inbox.rs:478`).
- **S10, one-process, one shared "reported" counter** makes a reconnect burst skip missed replies until the next attach (`channel-hub/src/missed.rs`): count per session.
- **S11, one-process, while the page serves alone a save starts the bots but the same hand edit does not** (`app/src/serve/control.rs:118`): the owner accepts the limit, or watch the two files there too.

## Nice to have

Page: a reused paste name that is exported does nothing; the Conversations list reads `/api/overview` every 10 s for bot names; a new `too_many_arguments` allow on `build_pass` the plan did not list; `915437b` alone fails `node --check` (squash `dd5f612` into it); the K8 tests use the plan's scope shape, not serve's; plan 3b of the conversations plan still names the old scope shape; titles accept bidi control characters; no CSP or `nosniff` on the page; channel names in three unlinked lists; `SessionIndex`'s "at most `limit + 1` rows" is not what the filters do, and one customer is found by paging a prefix list; the activity rebuilds cannot delete a row (the customers plan's erase needs it). One-process: two config reads on async threads; no rule on who may depend on `ns-admin`, and `CLAUDE.md` names neither new crate; a minted message id repeated after a clock change drops a message silently.

## For the owner

- One-process's four points, the reviewer's advice: D1's `phone(&rows[0].message)` accept; the narrower `TryChatEngines` port take it; removing the first bot rebuilds the next accept (reordering `[[bots]]` rebuilds two); the live area's missing inbox backlog matters most, add a step or strike it from section 1.
- Page Q1-Q13, hardest first: Q10 (a bot with its own account still sends its customers' text to Shared's provider through the judge and the remote encoder); Q3 (numbers in full, a token that never expires, customer ids in browser history, `last_text` kept with no retention); Q5 (`SessionIndex` and seven public types went into `core` on the recommendation, not an explicit yes; the first start rewrites `ns.sqlite`); Q8 (the file accepts 72 override paths, the page offers 13, and nothing proves the engine honours each per bot: cutting to the 13 is cheap now); Q4 (under `serve.auth = "shared"` web customers are channel `shared` and Customers lists none of them); Q11 (a second paste overwrites with no way back).
- Conversations: `forget_all` in one conversation does not reach the others' scopes (by design until the customers plan's erase).

## The fixes (the owner, 9 Dec: "M1-M4 and should-fixes")

M5 is the owner's check, not code. The nice-to-haves wait. Two lanes, so two builds at most:
**A** in this checkout on `one-process` (`settings`, `admin`, `app/src/admin`), **B** in `~/ns_wt2` on `lane2`
(`engine`, `core`, `memory-sqlite`, `channel-hub`, `channel-http`, `app/src/serve`), merged into `one-process`
at the end. One commit per must-fix, after `verify`; a should-fix group may share one. Each step's test first.

| Step | Lane | Fixes | Commit | Notes |
|---|---|---|---|---|
| F1 | A | M1 | | |
| F2 | A | M3 | | |
| F3 | A | M4 | | |
| F4 | A | S1 | | |
| F5 | A | S2, S3, S4 | | |
| F6 | B | M2 | | |
| F7 | B | S6, S7 | | |
| F8 | B | S5 | | |
| F9 | B | S9, S10 | | |
| F10 | B | S8 (a port change: the owner chose it) | | |
| F11 | B | S11 | `5d70c17` | While the page serves alone, `HandEdits` (serve's own `config.toml`/`.env` filter and debounce) wakes `refuse`, so a hand fix starts the bots; README line updated. 1 test (fails without the watch, 20/20). **Known:** a page save that does not fix the start leaves one pending wake, so the error and "still no bot" print once more; it does not loop |

Lane B (F6-F10) merged into `one-process` 9 Dec (`26b4910`); `verify` there: all steps passed, 2219 Rust tests and 43 `node --test` cases, 0 failed.

F11 merged 9 Dec (`bbe9462`); `verify` on `one-process`: all steps passed, 2220 Rust tests and 43 `node --test` cases, 0 failed.

## The fixes reviewed (9 Dec)

An independent review of F1-F11 (full text kept out of git, summarized here) found 1 must-fix, 4 should-fixes and 5 nice-to-haves.

| Step | Findings | Commit | Notes |
|---|---|---|---|
| G1 | 1 (must: M4 still open when Shared's summarizer is on a host of its own: a bot sent `OPENROUTER_API_KEY` there, and F2 could send Shared's summarizer key to OpenRouter), 2, 10 | `86941de` | A role passes the key check on one of Shared's hosts only with the key Shared sends there (`(endpoint, key)` pairs); F2 keeps Shared's role key only for a role the bot does not move, so a bot's own key and summarizer host load again; `preset_key_rule` doc corrected. 4 tests. Left: in one corner (Shared's summarizer model with a `provider:` prefix) the refusal's advice names the wrong field |
| G2 | 3, 4, 8 | `88a9b26` (merged `0c72536`) | Each bot's key on the page is resolved from its own entry with `bot_app`, so one broken bot no longer blanks the others; a local provider shows "no key needed"; a test pins F1's early return in `reload_into_environment`; the page token is refused in any letter case (server and both JS filters). 4 Rust, 2 `node --test` |
| Owner | 5 | | `every_page_read_searches_an_index` checks two queries `append` no longer runs; swapping them for `CONTACT_SESSIONS` edits an existing test |
| Later | 6, 7, 9 | | F11's extra try after a failed page save; a hand edit during the start missed by both watches; one bad `bots` cell fails the Customers list |

`verify` on `one-process` after G1 and G2: all steps passed, 2228 Rust tests and 45 `node --test` cases, 0 failed.

A second look at G1 (read only) found one case left, for the owner: a hand-edited `[[bots]]` entry that names its own `llm.api_key_env` and sets `llm.summarizer.base_url` to the same host Shared's summarizer uses with a key of its own sends the bot's key there and loads. The page cannot write a role `base_url`, and the bot named both the host and the key. Closing it (refuse unless the entry names `llm.summarizer.api_key_env`) is about 8 lines and a test.

The key picker seen rendered (headless Chrome, a scratch copy of the config with three bots): a bot on `mistral` with no key shows "its provider's: MISTRAL_API_KEY", one on `ollama` "no key needed: its provider is local", one with its own key "this bot's: …"; Shared's picker does not offer `NS_ADMIN_TOKEN`.

G3 (owner's yes, 9 Dec): that case is closed. A bot whose summarizer is on the host Shared's summarizer uses with a key of its own, away from the bot's own emitter, takes the bot's `llm.api_key_env` only when the entry names `llm.summarizer.api_key_env`; otherwise it is refused naming that field. A bot that moves its emitter to that host too loads on its own key. 3 tests (the refusal failed first). `verify`: all steps passed, 2231 Rust tests and 45 `node --test` cases, 0 failed.
