// The shell's places (docs/plans/2026-12-09-page.md, 3g): what an address means, where an old one
// goes now, which screen and which part of the page draws it, and the words for a time. Pure
// functions only: no DOM, no fetch, no storage, so `node --test crates/admin/ui-tests/` runs them
// as they are served. The shell (index.html) imports them and hands the ones settings.js and
// flows.js need on as window.nsShell.view.

// A bot's own screens, and Shared's, in the order the page offers them.
export const BOT_PARTS = ["settings", "flows", "conversations"];
export const SHARED_PARTS = ["settings", "keys", "library", "flows"];
// "Currently active" (3k): a message in the last N minutes; these are offered, 30 by default.
export const ACTIVE_CHOICES = [5, 30, 120];
export const ACTIVE_DEFAULT = 30;

const HOME = "#/bots";

// One segment of an address, decoded; null for a malformed escape.
function decoded(segment) {
  try {
    return decodeURIComponent(segment);
  } catch (e) {
    return null;
  }
}

// The query of a list place (`#/conversations?active=30&bot=sales`) as a plain object holding the
// keys with a value; an empty one says nothing.
function queryOf(text) {
  const out = {};
  for (const [key, value] of new URLSearchParams(text)) if (value !== "") out[key] = value;
  return out;
}

// What an address (`location.hash`, with or without its `#`) names, or null for one that names no
// place. The shapes:
//   { place: "bots" }                                   #/bots
//   { place: "bot", bot, part }                         #/bots/<id>[/settings|/flows|/conversations]
//   { place: "conversations", query }                   #/conversations?active=&bot=&channel=
//   { place: "conversation", session }                  #/conversation/<session, encoded>
//   { place: "customers", query }                       #/customers?channel=&q=
//   { place: "customer", channel, subject }             #/customer/<channel>/<subject>
//   { place: "shared", part }                           #/shared[/settings|/keys|/library|/flows]
// A bot's conversations carry their query too: { place: "bot", bot, part: "conversations", query }.
export function parseRoute(hash) {
  const text = String(hash || "").replace(/^#/, "");
  if (!text.startsWith("/")) return null;
  const at = text.indexOf("?");
  const path = at < 0 ? text : text.slice(0, at);
  const query = queryOf(at < 0 ? "" : text.slice(at + 1));
  const raw = path.split("/").slice(1);
  // A trailing slash names the same place.
  if (raw.length > 1 && raw[raw.length - 1] === "") raw.pop();
  const [head, ...rest] = raw;
  if (head === "bots") {
    if (!rest.length) return { place: "bots" };
    const bot = decoded(rest[0]);
    if (!bot || rest.length > 2) return null;
    const part = rest[1] === undefined ? "settings" : rest[1];
    if (!BOT_PARTS.includes(part)) return null;
    return part === "conversations"
      ? { place: "bot", bot, part, query }
      : { place: "bot", bot, part };
  }
  if (head === "conversations" && !rest.length) return { place: "conversations", query };
  if (head === "customers" && !rest.length) return { place: "customers", query };
  if (head === "conversation" && rest.length) {
    // A session id holds `/` (`sales/web/u1/c2`): the rest of the path is the id, encoded whole
    // or segment by segment.
    const session = decoded(rest.join("/"));
    return session ? { place: "conversation", session } : null;
  }
  if (head === "customer" && rest.length >= 2) {
    const channel = decoded(rest[0]);
    const subject = decoded(rest.slice(1).join("/"));
    return channel && subject ? { place: "customer", channel, subject } : null;
  }
  if (head === "shared") {
    if (rest.length > 1) return null;
    const part = rest[0] === undefined ? "settings" : rest[0];
    return SHARED_PARTS.includes(part) ? { place: "shared", part } : null;
  }
  return null;
}

// The address of a place, as parseRoute reads it back: `#/bots/sales/settings`.
export function routeHash(route) {
  const enc = encodeURIComponent;
  const withQuery = (path, query) => {
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(query || {})) {
      if (value !== "" && value !== null && value !== undefined) params.set(key, String(value));
    }
    const q = params.toString();
    return path + (q ? "?" + q : "");
  };
  switch (route && route.place) {
    case "bot":
      return route.part === "conversations"
        ? withQuery("#/bots/" + enc(route.bot) + "/conversations", route.query)
        : "#/bots/" + enc(route.bot) + "/" + (route.part || "settings");
    case "conversations":
      return withQuery("#/conversations", route.query);
    case "customers":
      return withQuery("#/customers", route.query);
    case "conversation":
      return "#/conversation/" + enc(route.session);
    case "customer":
      return "#/customer/" + enc(route.channel) + "/" + enc(route.subject);
    case "shared":
      return "#/shared/" + (route.part || "settings");
    default:
      return HOME;
  }
}

// Where an address of the page before its places goes now (3g), as the whole address to put in
// the bar (path, query and fragment), or null when it is a place already and nothing changes.
// `/#token=…` (the shell keeps the token first) and `#bot` go to the bots; `/flows?bot=x`, `#flows`
// with `?bot=x` and a bare `/?bot=x` (both opened on the Flows tab) to `#/bots/x/flows`, without a
// bot to `#/shared/flows`; `#connectors` and `#advanced` to Shared's settings, `#keys` to its keys.
// The query stays: its `?bot=` is the editor's load-time bot. Anything else goes home.
export function redirectOld(pathname, search, hash) {
  const fragment = String(hash || "").replace(/^#/, "");
  const query = String(search || "").replace(/^\?/, "");
  const bot = new URLSearchParams(query).get("bot");
  const onFlows = pathname === "/flows";
  const flows = bot ? "#/bots/" + encodeURIComponent(bot) + "/flows" : "#/shared/flows";
  let target;
  if (fragment.startsWith("/")) target = "#" + fragment;
  else if (new URLSearchParams(fragment).has("token")) target = HOME;
  else if (fragment === "") target = onFlows || bot ? flows : HOME;
  else if (fragment === "flows") target = flows;
  else if (fragment === "keys") target = "#/shared/keys";
  else if (fragment === "connectors" || fragment === "advanced") target = "#/shared/settings";
  else target = HOME;
  const address = "/" + (query ? "?" + query : "") + target;
  const now = (pathname || "/") + (query ? "?" + query : "") + "#" + fragment;
  return address === now ? null : address;
}

// Which item of the bar a place is under, and which part of the page draws it: `flows` (the
// editor, flows.js), `settings` (settings.js: the bot list, a bot's settings, Shared's settings,
// keys and library) or `activity` (conversations and customers).
export function screenOf(route) {
  const place = route && route.place;
  if (place === "bot") {
    const app = route.part === "flows" ? "flows"
      : route.part === "conversations" ? "activity" : "settings";
    return { tab: "bots", app };
  }
  if (place === "conversations" || place === "conversation") {
    return { tab: "conversations", app: "activity" };
  }
  if (place === "customers" || place === "customer") return { tab: "customers", app: "activity" };
  if (place === "shared") {
    return { tab: "shared", app: route.part === "flows" ? "flows" : "settings" };
  }
  return { tab: "bots", app: "settings" };
}

// The editor reads its bot once, at load, from `?bot=` (flows.js): the address to reload to when
// `route` is an editor place for another bot than the one loaded (none: the shared flows), or
// null when the loaded editor already is that place's, or the place is not an editor.
export function editorAddress(route, search) {
  if (screenOf(route).app !== "flows") return null;
  const wanted = route.place === "bot" ? route.bot : null;
  const params = new URLSearchParams(String(search || "").replace(/^\?/, ""));
  if ((params.get("bot") || null) === wanted) return null;
  if (wanted) params.set("bot", wanted);
  else params.delete("bot");
  const q = params.toString();
  return "/" + (q ? "?" + q : "") + routeHash(route);
}

// Flows per bot (3h). `list` is GET /api/flows?bot=<bot>'s answer: the bot's own flows, its
// `default` and `used_by` (each shared flow bots run as their default, with those bots). The
// shared flow the bot runs, { id, usedBy }, when its default is one, shown read-only in its
// editor; null when its default is its own flow, or none, or names no flow there is.
export function sharedDefault(list, bot) {
  if (!list || !bot || typeof list.default !== "string") return null;
  const own = Array.isArray(list.flows) ? list.flows : [];
  if (own.some((f) => f && f.id === list.default)) return null;
  const usedBy = list.used_by && Array.isArray(list.used_by[list.default])
    ? list.used_by[list.default] : [];
  return usedBy.includes(bot) ? { id: list.default, usedBy: usedBy.slice() } : null;
}

// Who runs a shared flow, in words: "used by sales, returns"; "used by no bot" for none.
export function usedByText(bots) {
  const named = Array.isArray(bots) ? bots.filter((b) => typeof b === "string" && b) : [];
  return named.length ? "used by " + named.join(", ") : "used by no bot";
}

// Which page draws a section of the schema (`/api/state`'s `sections`): "bot" (a bot's settings),
// "shared" (Shared's settings) or null (drawn by neither: the Flows tab's own section). A section
// holding a bot's own keys is the bot's; with no `[[bots]]` the one bot, local, writes
// config.toml itself, so the sections of the old Bot tab are its page; everything else is Shared's.
export function placeOf(section, hasBots) {
  if (!section || section.tab === "flows") return null;
  const fields = Array.isArray(section.fields) ? section.fields : [];
  if (fields.some((f) => f.owner === "bot")) return "bot";
  if (!hasBots && section.tab === "bot") return "bot";
  return "shared";
}

// Where one field is drawn (3f): "bot" (a key of a bot's entry only), "both" (Shared's value, which
// a bot may set for itself: its `per_bot` is "override") or "shared" (the process's, one for every
// bot).
export function fieldPlace(field) {
  if (field && field.owner === "bot") return "bot";
  if (field && field.per_bot === "override") return "both";
  return "shared";
}

// How long ago `at` was, at `now` (both Unix milliseconds, as the store keeps them): "just now",
// "4 min ago", "3 h ago", "yesterday", "12 days ago". A time ahead of `now` (another clock) is
// "just now"; no time at all is "never".
export function ago(at, now) {
  if (typeof at !== "number" || !Number.isFinite(at)) return "never";
  const minutes = Math.floor(Math.max(0, now - at) / 60000);
  if (minutes < 1) return "just now";
  if (minutes < 60) return minutes + " min ago";
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return hours + " h ago";
  const days = Math.floor(hours / 24);
  return days === 1 ? "yesterday" : days + " days ago";
}

// The words for the "active" filter (3k): "active in the last 30 min", "active in the last 2 h";
// anything that is not a positive number of minutes is "any time".
export function activeLabel(minutes) {
  const n = Number(minutes);
  if (!Number.isFinite(n) || n <= 0) return "any time";
  if (n >= 60 && n % 60 === 0) return "active in the last " + n / 60 + " h";
  return "active in the last " + n + " min";
}

// ---- A bot's settings over Shared (page plan 3e, 3f; step O6) ----

// The Shared paths that make a bot's provider account (3c), as `ns-admin`'s ACCOUNT_PATHS: resetting
// one of them resets them all.
export const ACCOUNT_PATHS = [
  "llm.provider", "llm.base_url", "llm.api_key_env",
  "llm.emitter.base_url", "llm.emitter.api_key_env",
  "llm.summarizer.base_url", "llm.summarizer.api_key_env",
];
// A bot's key fields (3e): the variable each names is picked from the saved ones or pasted.
export const KEY_PATHS = ["llm.api_key_env", "telegram_token_env"];
// The page's own token (`ns-admin`'s ADMIN_TOKEN_VAR): never a bot's key.
export const PAGE_TOKEN = "NS_ADMIN_TOKEN";

// Whether `path` is one of a bot's provider account keys.
export function isAccountPath(path) {
  return ACCOUNT_PATHS.includes(path);
}

// A value as words, for "shared: …": a flag on or off, a list joined, and nothing written as the
// field's default ("default: openrouter").
export function valueText(field, value) {
  const unset = value === null || value === undefined ||
    (typeof value === "string" && value.trim() === "") || (Array.isArray(value) && !value.length);
  if (unset) return "default: " + ((field && field.default) || "none");
  if (value === true) return "on";
  if (value === false) return "off";
  if (Array.isArray(value)) return value.join(", ");
  return String(value);
}

// What Shared says beside a field some bots set for themselves (`/api/state`'s `overrides`):
// "2 bots set their own: sales, returns"; "" when none does.
export function overrideText(ids) {
  const named = Array.isArray(ids) ? ids.filter((id) => typeof id === "string" && id) : [];
  if (!named.length) return "";
  return named.length === 1
    ? "1 bot sets its own: " + named[0]
    : named.length + " bots set their own: " + named.join(", ");
}

// The key picker's lists for one bot's key field (3e). `row` is the bot's `/api/state` row, whose
// `keys[path]` is `{ own, shared }`, each `{ name, set }` or null, with `resolved` beside them
// when the bot names no key (review S2): the variable its provider resolves to; `vault` is
// `/api/vault`'s entries. The answer:
//   current:  { kind: "own" | "shared" | "provider" | "local" | "none", name, set }  what the field resolves to now
//   shared:   { name, set } or null                           Shared's key (none for Telegram)
//   fallback: { kind: "shared" | "provider" | "local", name, set } or null  what naming no key
//             of its own gives: none on a local provider ("local", name null), its provider's
//             key where that is not Shared's, else Shared's
//   saved:    [{ name, set }]                                 the variables it may pick instead
// `saved` is the vault in its order without the page's own token and the fallback (offered
// apart), for Telegram without a token another bot names, and with the bot's own variable first
// when the vault does not list it.
export function keyChoices(path, bot, row, vault) {
  const key = (row && row.keys && row.keys[path]) || {};
  const pair = (v) => (v && typeof v.name === "string" && v.name
    ? { name: v.name, set: !!v.set } : null);
  const own = pair(key.own);
  const shared = path === "telegram_token_env" ? null : pair(key.shared);
  const resolved = path === "telegram_token_env" ? null : pair(key.resolved);
  // Fix review 3b: `resolved` is `{ local: true }` for a local provider, which needs no key.
  const local = path !== "telegram_token_env" && !!(key.resolved && key.resolved.local === true);
  const fallback = local ? { kind: "local", name: null, set: false }
    : resolved && (!shared || resolved.name !== shared.name)
    ? { kind: "provider", ...resolved } : shared ? { kind: "shared", ...shared } : null;
  const current = own ? { kind: "own", ...own }
    : fallback || { kind: "none", name: null, set: false };
  const otherBots = (entry) => (Array.isArray(entry.referenced_by) ? entry.referenced_by : [])
    .some((r) => {
      const m = /^bots\.(.+)\.telegram_token_env$/.exec(String((r && r.path) || ""));
      return !!m && m[1] !== bot;
    });
  const saved = (Array.isArray(vault) ? vault : [])
    .filter((s) => s && typeof s.name === "string" && s.name)
    // Fix review 8: Windows variable names ignore case.
    .filter((s) => s.name.toUpperCase() !== PAGE_TOKEN && !(fallback && s.name === fallback.name))
    .filter((s) => path !== "telegram_token_env" || !otherBots(s))
    .map((s) => ({ name: s.name, set: !!s.set }));
  if (own && !saved.some((s) => s.name === own.name)) saved.unshift(own);
  return { current, shared, fallback, saved };
}

// A key choice as words (review S2): "this bot's: X · set", "Shared's: X · not set", or
// "its provider's: X · set" for a provider of the bot's own whose key is not Shared's, or "no key needed" for a local
// provider (fix review 3b).
export function keyText(choice) {
  if (choice.kind === "local") return "no key needed: its provider is local";
  const whose = choice.kind === "own" ? "this bot's" : choice.kind === "provider"
    ? "its provider's" : "Shared's";
  return whose + ": " + choice.name + " · " + (choice.set ? "set" : "not set");
}

// ---- Conversations (page plan P7, 3g, 3k): the list, its filters and pages, a transcript ----

// The channels the list's filter offers, besides "any": the customers' three, the shared web
// window, and the command line.
export const LIST_CHANNELS = ["web", "whatsapp", "telegram", "shared", "cli"];
// The rows asked for at a time; the server gives at most 100, 50 when left out.
export const LIST_PAGE = 50;

// The filters a list place's address holds, each "" for none: `{ bot, channel, active, customer }`.
// A bot's own conversations (#/bots/<id>/conversations) are always that bot's. `active` is a
// positive whole number of minutes, or "" (any time) for anything else.
export function listFilters(route) {
  const query = (route && route.query) || {};
  const text = (key) => (typeof query[key] === "string" ? query[key] : "");
  const active = /^[1-9][0-9]*$/.test(text("active")) ? text("active") : "";
  return {
    bot: route && route.place === "bot" ? String(route.bot || "") : text("bot"),
    channel: text("channel"),
    active,
    customer: text("customer"),
  };
}

// The read of one page of the list: `/api/conversations?…` with the filters that are set, the
// page's size, and `before` (the last answer's `next`, { before_at, before_session }) for an
// older page.
export function conversationsUrl(filters, before, limit) {
  const params = new URLSearchParams();
  for (const key of ["bot", "channel", "customer", "active"]) {
    const value = filters && filters[key];
    if (value !== undefined && value !== null && value !== "") params.set(key, String(value));
  }
  if (before && before.before_at !== undefined && before.before_session !== undefined) {
    params.set("before_at", String(before.before_at));
    params.set("before_session", String(before.before_session));
  }
  params.set("limit", String(limit || LIST_PAGE));
  return "/api/conversations?" + params.toString();
}

// The read of one page of a transcript: `/api/conversation?session=…`, the messages before the
// event `before` (the last answer's `next.before`) when there is one.
export function transcriptUrl(session, before, limit) {
  const params = new URLSearchParams();
  params.set("session", String(session));
  if (typeof before === "number") params.set("before", String(before));
  params.set("limit", String(limit || LIST_PAGE));
  return "/api/conversation?" + params.toString();
}

// The list after a refresh. `shown` is what is on the page, `fresh` the first page read again,
// both { rows, next }. The rows shown past the fresh page (read with Older) stay, and so does the
// way on to older ones, only when the fresh page ends on a row the page shows unchanged: then
// nothing can be missing between them. Otherwise the fresh page alone is the list. `since` (Unix
// ms, or null) is the "active" filter's start now: a row kept from before that has gone quiet
// since goes.
export function mergeRefresh(shown, fresh, since) {
  const freshRows = Array.isArray(fresh && fresh.rows) ? fresh.rows : [];
  const freshNext = (fresh && fresh.next) || null;
  const shownRows = Array.isArray(shown && shown.rows) ? shown.rows : [];
  const last = freshRows[freshRows.length - 1];
  if (!freshNext || !last) return { rows: freshRows, next: freshNext };
  const at = shownRows.findIndex((r) => r.session === last.session && r.last_at === last.last_at);
  if (at < 0) return { rows: freshRows, next: freshNext };
  const seen = new Set(freshRows.map((r) => r.session));
  const quiet = (r) => typeof since === "number" && r.last_at < since;
  const older = shownRows.slice(at + 1).filter((r) => !seen.has(r.session) && !quiet(r));
  if (!older.length) return { rows: freshRows, next: freshNext };
  return { rows: freshRows.concat(older), next: (shown && shown.next) || null };
}

// A transcript after a refresh, as mergeRefresh: `shown` and `fresh` are { messages, next }, the
// messages oldest first. The older messages shown stay only when the fresh page starts on one the
// page shows; the result is in id order, each message once.
export function mergeTranscript(shown, fresh) {
  const freshMessages = Array.isArray(fresh && fresh.messages) ? fresh.messages : [];
  const freshNext = (fresh && fresh.next) || null;
  const shownMessages = Array.isArray(shown && shown.messages) ? shown.messages : [];
  const first = freshMessages[0];
  if (!freshNext || !first || !shownMessages.some((m) => m.id === first.id)) {
    return { messages: freshMessages, next: freshNext };
  }
  const byId = new Map();
  for (const m of shownMessages) byId.set(m.id, m);
  for (const m of freshMessages) byId.set(m.id, m);
  const messages = [...byId.values()].sort((a, b) => a.id - b.id);
  const reachesOlder = shownMessages.some((m) => m.id < first.id);
  return { messages, next: reachesOlder ? (shown && shown.next) || null : freshNext };
}

// A conversation's badges (3k), each { text, tone } with tone "", "ok", "warn" or "bad": closed,
// a window open (web and shared only; null windows means the process cannot tell), answering,
// messages waiting, messages not answered.
export function rowBadges(row) {
  const out = [];
  if (!row) return out;
  const n = (v) => (typeof v === "number" && v > 0 ? v : 0);
  if (row.state === "closed") out.push({ text: "closed", tone: "" });
  if ((row.channel === "web" || row.channel === "shared") && n(row.windows)) {
    out.push({ text: n(row.windows) === 1 ? "window open" : n(row.windows) + " windows open", tone: "ok" });
  }
  if (n(row.answering)) out.push({ text: "answering", tone: "ok" });
  if (n(row.waiting)) out.push({ text: n(row.waiting) + " waiting", tone: "warn" });
  if (n(row.not_answered)) out.push({ text: n(row.not_answered) + " not answered", tone: "bad" });
  return out;
}

// Whose a conversation is, in words (hazard 7): the bot's id; "other" for an id of an odd shape
// (no bot); "sales (removed)" for a bot config.toml no longer lists. `known` is the listed bots'
// ids, or null when they are not known, and then every bot is taken as listed.
export function botLabel(bot, known) {
  if (!bot) return "other";
  if (Array.isArray(known) && !known.includes(bot)) return bot + " (removed)";
  return bot;
}

// What a conversation is called in the list: its title, else who it is with, else its id.
export function conversationName(row) {
  if (!row) return "";
  if (typeof row.title === "string" && row.title) return row.title;
  if (typeof row.customer === "string" && row.customer) return row.customer;
  if (row.channel && row.subject) return row.channel + " " + row.subject;
  return String(row.session || "");
}

// Who said a message of a transcript, in words: "Customer", "Bot", or "Note" (a reply failed).
export function whoLabel(who) {
  return who === "customer" ? "Customer" : who === "bot" ? "Bot" : "Note";
}

// ---- Customers (page plan 3k; step P8) ----

// The channels a customer can be on: the index keeps contacts for these only (3i).
export const CUSTOMER_CHANNELS = ["web", "whatsapp", "telegram"];

// The filters the customers' address holds, each "" for none: `{ channel, q, active }`. `q` is the
// start of a subject, as typed; `active` as listFilters reads it.
export function customerFilters(route) {
  const query = (route && route.query) || {};
  const text = (key) => (typeof query[key] === "string" ? query[key] : "");
  const active = /^[1-9][0-9]*$/.test(text("active")) ? text("active") : "";
  return { channel: text("channel"), q: text("q").trim(), active };
}

// The read of one page of customers: `/api/customers?…` with the filters that are set, the page's
// size, and `before` (the last answer's `next`: { before_at, before_channel, before_subject }, which
// go together or not at all) for an older page.
export function customersUrl(filters, before, limit) {
  const params = new URLSearchParams();
  for (const key of ["channel", "q", "active"]) {
    const value = filters && filters[key];
    if (value !== undefined && value !== null && value !== "") params.set(key, String(value));
  }
  if (before && before.before_at !== undefined && typeof before.before_channel === "string"
    && typeof before.before_subject === "string") {
    params.set("before_at", String(before.before_at));
    params.set("before_channel", before.before_channel);
    params.set("before_subject", before.before_subject);
  }
  params.set("limit", String(limit || LIST_PAGE));
  return "/api/customers?" + params.toString();
}

// The read of one customer, with their facts: `/api/customer?customer=<channel>/<subject>`.
export function customerUrl(channel, subject) {
  const params = new URLSearchParams();
  params.set("customer", String(channel) + "/" + String(subject));
  return "/api/customer?" + params.toString();
}

// The place of a customer the server names `<channel>/<subject>` (`web/u1`; a subject may hold `/`),
// or null for a name of another shape.
export function customerPlace(key) {
  const text = typeof key === "string" ? key : "";
  const slash = text.indexOf("/");
  if (slash <= 0 || slash === text.length - 1) return null;
  return { place: "customer", channel: text.slice(0, slash), subject: text.slice(slash + 1) };
}

// A fact's value as text: a string as it is, anything else (a number, a list, an object) as JSON.
export function factText(value) {
  if (typeof value === "string") return value;
  if (value === undefined) return "";
  return JSON.stringify(value);
}
