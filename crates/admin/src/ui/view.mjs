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
