# Settings: Shared, a bot's own values, and keys

How the settings page (`ns-app serve`'s page, or `ns-app admin`) and `config.toml` split the
settings between what every bot shares and what one bot sets for itself. The page writes
exactly what this file describes; a hand edit of the same keys does the same thing. The page's
design is `docs/plans/2026-12-09-page.md`; the places and the token are in
`docs/connecting-clients.md`, section 0.

## Shared

Shared is `config.toml`'s own tables (`[llm]`, `[memory]`, `[chat]`, `[router]`, ...): the
defaults every bot starts from. On the page it is **Shared** at the right end of the bar, with four
screens:

- **Settings**: the defaults, each field saying how many bots set their own value and which; and
  the settings that belong to the process, not to a bot (addresses, the store, auth, the platform
  accounts, the catalogue, the pointer, recall, local models, the store-wide memory knobs).
- **Keys**: every variable the configuration names, whether it has a value, and a box to give it one.
- **Library** and **Flows**: the shared library and the shared flows.

## A bot's own values

A `[[bots]]` entry may set, for that bot alone, any setting `BOT_OVERRIDES` lists
(`crates/settings/src/bots.rs`): the model and its provider account, the model's shape (reasoning,
token caps, sampling), the turn knobs of `[engine]`, the per-turn `[memory]` knobs, the learning
pass's switch and budgets, routing, buttons and forms (`[chat]`), and `[templates]`. It writes
them as dotted keys in its entry, with Shared's names:

```toml
[[bots]]
id = "sales"
model = "anthropic/claude-haiku-5.5"
memory.window_turns = 10
chat.elements = true
```

- A key left out takes Shared's value, now and after Shared changes. A key set is the bot's.
- A table merges key by key; any other value, **a list included, replaces** Shared's whole value
  (`router.recall_cues = ["..."]` is the bot's list, not Shared's plus one).
- A key outside the list, or a value of the wrong type, is refused at load, naming the bot and the
  key: a typo never silently does nothing.

On the page, a bot's **Settings** list every setting it may set. Each shows Shared's value and
**Set for this bot**; a value of the bot's own is marked, with **Reset to shared**, which takes the
key out of the entry. Saving rebuilds that bot alone, live, while the others serve.

### Its own provider account

The provider account is `llm.provider`, `llm.base_url`, `llm.api_key_env` and a role's `base_url`
and `api_key_env`. A bot that sets any of them has an account of its own, and the page resets them
together.

- **Only its own key** (`llm.api_key_env`): it keeps Shared's provider, model and shape, on its own
  key, with its own rate limit.
- **Another provider or endpoint**: Shared's provider, endpoint, key, role models and shapes are
  dropped for that bot, so it needs its own `model` (or takes the preset's default).
- The bot's judge and the store's encoder stay on Shared's account: the store is one.
- Refused at load: a named key that another variable would beat, and two configurations on one
  endpoint and key variable that ask for different intervals.

## Keys are named variables

A key never goes into `config.toml`. The config names a variable; the value lives in `.env` beside
it (or is exported into the process). Only keys are variables: every other setting is Shared's
value or the bot's own.

- A bot's key field picks a saved variable from a list, or takes a **pasted key**. A pasted key is
  saved to `.env` as a variable named for that bot, `NS_BOT_<ID>_<PURPOSE>` (`NS_BOT_SALES_LLM_KEY`,
  `NS_BOT_SALES_TELEGRAM_TOKEN`; the id upper-cased, `-` as `_`), `_2`, `_3`, ... when taken. Pasting
  again into a field that holds that bot's page-made variable replaces its value. The value is
  never shown again.
- Removing a variable on the Keys screen is refused while anything names it, Shared or a bot,
  naming who.
- The page's own token, `NS_ADMIN_TOKEN`, is never offered as a bot's key.

## What a running serve picks up

- A bot's own value, its own provider account, or its own key's value in `.env`: that bot is
  rebuilt, live; the others are not touched.
- A key exported into the process before it started stays as exported: editing `.env` does not
  change it.
- Shared's values that a bot reads (`[memory]`, `[chat]`, `[router]`, ...): every bot whose
  resulting settings change is rebuilt; a bot that sets its own value for the changed key is not.
- Shared's provider account and its key, and the process's settings (`[serve]`, `[auth]`,
  `[http]`, `[store]`, ...): the page says "needs a restart", naming them. `config.example.toml`
  lists them.
