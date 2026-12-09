// Conversations (docs/plans/2026-12-09-page.md, P7; 3g, 3k): the list across bots and channels
// (#/conversations?active=&bot=&channel=), a bot's own (#/bots/<id>/conversations), and one
// conversation's transcript (#/conversation/<session>), all read-only, drawn into the shell's
// #activity-main. The list pages back with Older and is read again every 10 seconds while the
// page is visible; so is an open transcript. Everything the server says is set as text, never as
// markup: a customer's words are theirs. A module of its own: it imports the pure helpers from
// view.mjs and adds no name to the page.
import {
  routeHash, ago, activeLabel, ACTIVE_CHOICES, LIST_CHANNELS, listFilters, conversationsUrl,
  transcriptUrl, mergeRefresh, mergeTranscript, rowBadges, botLabel, conversationName, whoLabel,
} from "/ui/view.mjs";

// The token came in the link's fragment; the shell has moved it into sessionStorage.
const TOKEN = sessionStorage.getItem("ns_admin_token") || "";
const REFRESH_MS = 10000;

const app = document.getElementById("activity-app");
const main = document.getElementById("activity-main");

// What is drawn now: null on any place but these, else
//   { kind: "list", key, route, filters, rows, next, known, parts }
//   { kind: "transcript", key, route, session, row, messages, next, parts }
// `parts` are the nodes a read redraws; the filters stay as they are while a select is open.
let current = null;
// Raised on every new place, so an answer for a place that is gone draws nothing.
let generation = 0;
// A read for the place on the page is under way: a refresh waits for the next tick.
let reading = false;
// The list a transcript was opened from, to go back to.
let backTo = "#/conversations";

function node(tag, cls, text) {
  const n = document.createElement(tag);
  if (cls) n.className = cls;
  if (text !== undefined && text !== null) n.textContent = String(text);
  return n;
}

function anchor(text, href, cls) {
  const a = node("a", cls, text);
  a.href = href;
  return a;
}

// A time as "4 min ago", with the date and time itself on hover.
function when(at, prefix) {
  const span = node("span", null, (prefix || "") + ago(at, Date.now()));
  if (typeof at === "number") span.title = new Date(at).toLocaleString();
  return span;
}

async function read(path) {
  const res = await fetch(path, { headers: { "authorization": "Bearer " + TOKEN } });
  const answered = await res.json().catch(() => ({}));
  if (!res.ok || answered.error) {
    throw new Error(answered.error || ("the server answered " + res.status));
  }
  return answered;
}

function isMine(route) {
  if (!route) return false;
  return route.place === "conversations" || route.place === "conversation"
    || (route.place === "bot" && route.part === "conversations");
}

function go(to) {
  if (window.nsShell && window.nsShell.go) window.nsShell.go(to);
  else location.hash = routeHash(to);
}

// ---- the list ----

function drawList(route) {
  const filters = listFilters(route);
  const ofBot = route.place === "bot";
  const parts = {
    status: node("p", "dim", "Reading…"),
    list: node("ul", "conv-list"),
    more: node("p", "conv-more"),
    botSelect: null,
  };
  const heading = node("h2", null, ofBot ? "Conversations of " + route.bot : "Conversations");
  const form = node("div", "conv-filters");

  // A filter's change is a new address: a reload or a pasted link keeps it.
  const withFilter = (key, value) => {
    const query = { ...(route.query || {}) };
    if (value) query[key] = value;
    else delete query[key];
    return ofBot ? { place: "bot", bot: route.bot, part: "conversations", query }
      : { place: "conversations", query };
  };
  const select = (label, key, options, value) => {
    const box = node("label", null, label + " ");
    const s = node("select");
    for (const [v, text] of options) {
      const o = node("option", null, text);
      o.value = v;
      s.append(o);
    }
    s.value = value;
    s.addEventListener("change", () => go(withFilter(key, s.value)));
    box.append(s);
    form.append(box);
    return s;
  };

  if (!ofBot) {
    const bots = [["", "any bot"]];
    if (filters.bot) bots.push([filters.bot, filters.bot]);
    parts.botSelect = select("Bot", "bot", bots, filters.bot);
  }
  const channels = [["", "any channel"], ...LIST_CHANNELS.map((c) => [c, c])];
  if (filters.channel && !LIST_CHANNELS.includes(filters.channel)) {
    channels.push([filters.channel, filters.channel]);
  }
  select("Channel", "channel", channels, filters.channel);
  const active = [["", activeLabel(0)], ...ACTIVE_CHOICES.map((m) => [String(m), activeLabel(m)])];
  if (filters.active && !ACTIVE_CHOICES.map(String).includes(filters.active)) {
    active.push([filters.active, activeLabel(filters.active)]);
  }
  select("Active", "active", active, filters.active);
  if (filters.customer) {
    const line = node("span", "conv-customer", "with ");
    line.append(node("span", "mono", filters.customer), " ");
    line.append(anchor("show everyone", routeHash(withFilter("customer", ""))));
    form.append(line);
  }

  main.replaceChildren(heading, form, parts.status, parts.list, parts.more);
  current = {
    kind: "list", key: routeHash(route), route, filters, rows: [], next: null, known: null, parts,
  };
  backTo = routeHash(route);
}

// The bots config.toml lists, for the bot filter and the "(removed)" mark; null when unknown.
async function knownBots() {
  try {
    const overview = await read("/api/overview");
    return Array.isArray(overview.bots) ? overview.bots.map((b) => b.bot) : null;
  } catch (e) {
    return null;
  }
}

function fillBotSelect(state) {
  const s = state.parts.botSelect;
  if (!s || !Array.isArray(state.known)) return;
  // Not while it is open or in use: rebuilding its options would close it.
  if (document.activeElement === s) return;
  const value = state.filters.bot;
  const ids = state.known.slice();
  if (value && !ids.includes(value)) ids.push(value);
  const options = [["", "any bot"], ...ids.map((id) => [id, botLabel(id, state.known)])];
  s.replaceChildren(...options.map(([v, text]) => {
    const o = node("option", null, text);
    o.value = v;
    return o;
  }));
  s.value = value;
}

function listRow(row, known) {
  const item = node("li", "conv-row");
  const top = node("div", "conv-top");
  top.append(anchor(conversationName(row), routeHash({ place: "conversation", session: row.session }),
    "conv-name"));
  for (const badge of rowBadges(row)) top.append(node("span", "badge " + badge.tone, badge.text));
  const meta = node("div", "dim conv-meta");
  meta.append(
    node("span", null, botLabel(row.bot, known)),
    " · ", node("span", null, row.channel || "other"),
    " · ", when(row.last_at),
    " · ", node("span", null, row.turns === 1 ? "1 turn" : (row.turns || 0) + " turns"));
  item.append(top, meta);
  if (row.last_text) item.append(node("div", "conv-last", row.last_text));
  return item;
}

function paintList(state) {
  const { parts, rows, next, filters } = state;
  fillBotSelect(state);
  parts.list.replaceChildren(...rows.map((row) => listRow(row, state.known)));
  parts.status.className = "dim";
  if (!rows.length) {
    parts.status.textContent = "No conversation" +
      (filters.active ? " " + activeLabel(filters.active) : "") + ".";
  } else {
    parts.status.textContent = rows.length + (next ? "+" : "") + " shown, newest first. " +
      "Read again every 10 seconds while this page is open.";
  }
  parts.more.replaceChildren();
  if (next) {
    const older = node("button", null, "Older");
    older.type = "button";
    older.addEventListener("click", () => readOlder(state, older));
    parts.more.append(older);
  }
}

function paintError(state, error) {
  state.parts.status.className = "bad";
  state.parts.status.textContent = error.message || String(error);
}

// The "active" filter's start now, for mergeRefresh.
function sinceOf(filters) {
  return filters.active ? Date.now() - Number(filters.active) * 60000 : null;
}

// The first page; `again` keeps the older pages shown (a refresh).
async function readList(state, again) {
  const at = generation;
  reading = true;
  try {
    const [page, known] = await Promise.all([
      read(conversationsUrl(state.filters, null)),
      knownBots(),
    ]);
    if (at !== generation) return;
    const fresh = { rows: page.conversations || [], next: page.next || null };
    const merged = again ? mergeRefresh(state, fresh, sinceOf(state.filters)) : fresh;
    state.rows = merged.rows;
    state.next = merged.next;
    state.known = known;
    paintList(state);
  } catch (e) {
    if (at === generation) paintError(state, e);
  } finally {
    reading = false;
  }
}

async function readOlder(state, button) {
  if (reading) return;
  const at = generation;
  button.disabled = true;
  reading = true;
  try {
    const page = await read(conversationsUrl(state.filters, state.next));
    if (at !== generation) return;
    const seen = new Set(state.rows.map((r) => r.session));
    state.rows = state.rows.concat((page.conversations || []).filter((r) => !seen.has(r.session)));
    state.next = page.next || null;
    paintList(state);
  } catch (e) {
    if (at === generation) { paintError(state, e); button.disabled = false; }
  } finally {
    reading = false;
  }
}

// ---- one conversation ----

function drawTranscript(route) {
  const parts = {
    head: node("div", "conv-head"),
    more: node("p", "conv-more"),
    messages: node("ol", "conv-messages"),
    status: node("p", "dim", "Reading…"),
  };
  const back = anchor("‹ back to the list", backTo, "conv-back");
  main.replaceChildren(back, parts.head, parts.more, parts.messages, parts.status);
  current = {
    kind: "transcript", key: routeHash(route), route, session: route.session, row: null,
    messages: [], next: null, parts,
  };
}

function paintHead(state) {
  const row = state.row;
  const head = state.parts.head;
  if (!row) return;
  const title = node("h2", null, conversationName(row));
  for (const badge of rowBadges(row)) title.append(" ", node("span", "badge " + badge.tone, badge.text));
  const meta = node("p", "dim conv-meta");
  meta.append(node("span", "mono", row.session));
  if (row.bot) {
    meta.append(" · bot ", anchor(row.bot, routeHash({ place: "bot", bot: row.bot, part: "conversations" })));
  }
  if (row.customer) {
    const slash = row.customer.indexOf("/");
    meta.append(" · ", anchor(row.customer, routeHash({
      place: "customer", channel: row.customer.slice(0, slash), subject: row.customer.slice(slash + 1),
    })));
  } else if (row.channel) {
    meta.append(" · " + row.channel);
  }
  meta.append(" · ", when(row.first_at, "began "), " · ", when(row.last_at, "last "),
    " · " + (row.turns === 1 ? "1 turn" : (row.turns || 0) + " turns"));
  head.replaceChildren(title, meta);
}

function paintTranscript(state) {
  const { parts, messages, next } = state;
  paintHead(state);
  parts.messages.replaceChildren(...messages.map((m) => {
    const item = node("li", "conv-msg " + (m.who === "customer" ? "from-customer"
      : m.who === "bot" ? "from-bot" : "note"));
    const said = node("div", "conv-who");
    said.append(node("b", null, whoLabel(m.who)), " ", when(m.at));
    item.append(said, node("div", "conv-text", m.text));
    return item;
  }));
  parts.more.replaceChildren();
  if (next) {
    const older = node("button", null, "Older messages");
    older.type = "button";
    older.addEventListener("click", () => readOlderMessages(state, older));
    parts.more.append(older);
  }
  parts.status.className = "dim";
  parts.status.textContent = messages.length
    ? "Read-only. Read again every 10 seconds while this page is open."
    : "No message in this conversation.";
}

async function readTranscript(state, again) {
  const at = generation;
  reading = true;
  try {
    const page = await read(transcriptUrl(state.session, null));
    if (at !== generation) return;
    const fresh = { messages: page.messages || [], next: page.next ? page.next.before : null };
    const merged = again ? mergeTranscript(state, fresh) : fresh;
    const first = !state.row;
    state.row = page.conversation || state.row;
    state.messages = merged.messages;
    state.next = merged.next;
    paintTranscript(state);
    // The newest message is at the bottom: open there.
    if (first) window.scrollTo(0, document.body.scrollHeight);
  } catch (e) {
    if (at === generation) paintError(state, e);
  } finally {
    reading = false;
  }
}

async function readOlderMessages(state, button) {
  if (reading) return;
  const at = generation;
  button.disabled = true;
  reading = true;
  try {
    const page = await read(transcriptUrl(state.session, state.next));
    if (at !== generation) return;
    const seen = new Set(state.messages.map((m) => m.id));
    state.messages = (page.messages || []).filter((m) => !seen.has(m.id)).concat(state.messages);
    state.next = page.next ? page.next.before : null;
    paintTranscript(state);
  } catch (e) {
    if (at === generation) { paintError(state, e); button.disabled = false; }
  } finally {
    reading = false;
  }
}

// ---- the place, and the refresh ----

// The shell has shown `route` (and drawn its placeholder): draw over it when it is ours.
function showPlace(route) {
  generation += 1;
  reading = false;
  if (!isMine(route)) { current = null; return; }
  if (route.place === "conversation") {
    drawTranscript(route);
    readTranscript(current, false);
  } else {
    drawList(route);
    readList(current, false);
  }
}

function refresh() {
  if (!current || reading || app.hidden || document.visibilityState !== "visible") return;
  if (current.kind === "list") readList(current, true);
  else readTranscript(current, true);
}

window.addEventListener("ns:route", (e) => showPlace(e.detail));
setInterval(refresh, REFRESH_MS);
document.addEventListener("visibilitychange", refresh);
// The shell showed its first place before this script loaded.
showPlace(window.nsShell && window.nsShell.route ? window.nsShell.route() : null);
