// Customers (docs/plans/2026-12-09-page.md, P8; 3g, 3k): the list (#/customers?channel=&q=&active=)
// and one customer (#/customer/<channel>/<subject>): who wrote, on which channel, to which bots,
// when, and the facts the bots keep about them. A customer is a contact, (channel, subject): no
// name, no consent, no one person across two channels. Read-only, drawn into the shell's
// #activity-main. Everything the server says is set as text, never as markup. A module of its own,
// as conversations.js: it imports the pure helpers from view.mjs and adds no name to the page.
import {
  routeHash, ago, activeLabel, ACTIVE_CHOICES, CUSTOMER_CHANNELS, customerFilters, customersUrl,
  customerUrl, customerPlace, factText, conversationsUrl, rowBadges,
} from "/ui/view.mjs";

// The token came in the link's fragment; the shell has moved it into sessionStorage.
const TOKEN = sessionStorage.getItem("ns_admin_token") || "";
// How many of a customer's conversations their page shows; the rest are a link away.
const THEIR_CONVERSATIONS = 10;

const main = document.getElementById("activity-main");

// Raised on every new place, so an answer for a place that is gone draws nothing.
let generation = 0;
// The list a customer was opened from, to go back to.
let backTo = "#/customers";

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

function go(to) {
  if (window.nsShell && window.nsShell.go) window.nsShell.go(to);
  else location.hash = routeHash(to);
}

function count(n, one, many) {
  const k = typeof n === "number" ? n : 0;
  return k + " " + (k === 1 ? one : many);
}

// The bots a customer wrote to, each a link to that bot's conversations with them.
function botLinks(bots, customer) {
  const span = node("span");
  const list = Array.isArray(bots) ? bots : [];
  if (!list.length) span.textContent = "no bot";
  list.forEach((bot, i) => {
    if (i) span.append(", ");
    span.append(anchor(bot, routeHash({
      place: "bot", bot, part: "conversations", query: customer ? { customer } : {},
    })));
  });
  return span;
}

// ---- the list ----

function drawList(route) {
  const filters = customerFilters(route);
  const parts = {
    status: node("p", "dim", "Reading…"),
    list: node("ul", "conv-list"),
    more: node("p", "conv-more"),
  };
  const form = node("div", "conv-filters");
  // A filter's change is a new address: a reload or a pasted link keeps it.
  const withFilter = (key, value) => {
    const query = { ...(route.query || {}) };
    if (value) query[key] = value;
    else delete query[key];
    return { place: "customers", query };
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
  };

  const channels = [["", "any channel"], ...CUSTOMER_CHANNELS.map((c) => [c, c])];
  if (filters.channel && !CUSTOMER_CHANNELS.includes(filters.channel)) {
    channels.push([filters.channel, filters.channel]);
  }
  select("Channel", "channel", channels, filters.channel);
  const active = [["", activeLabel(0)], ...ACTIVE_CHOICES.map((m) => [String(m), activeLabel(m)])];
  if (filters.active && !ACTIVE_CHOICES.map(String).includes(filters.active)) {
    active.push([filters.active, activeLabel(filters.active)]);
  }
  select("Active", "active", active, filters.active);

  // The search is the start of a subject (a phone number, a Telegram id, a web user). Taken on
  // Enter or when the box is left, not on every key: a new address redraws this screen.
  const search = node("label", null, "Starts with ");
  const box = node("input");
  box.type = "search";
  box.value = filters.q;
  box.placeholder = "420777…";
  box.addEventListener("change", () => go(withFilter("q", box.value.trim())));
  search.append(box);
  form.append(search);

  main.replaceChildren(node("h2", null, "Customers"), form, parts.status, parts.list, parts.more);
  backTo = routeHash(route);
  return { filters, parts, rows: [], next: null };
}

function listRow(row) {
  const item = node("li", "conv-row");
  const top = node("div", "conv-top");
  const place = customerPlace(row.customer);
  top.append(place ? anchor(row.customer, routeHash(place), "conv-name mono")
    : node("span", "conv-name mono", row.customer));
  const meta = node("div", "dim conv-meta");
  meta.append(
    node("span", null, row.channel),
    " · to ", botLinks(row.bots, row.customer),
    " · ", when(row.last_at, "last "),
    " · ", when(row.first_at, "first "),
    " · ", node("span", null, count(row.sessions, "conversation", "conversations")));
  item.append(top, meta);
  return item;
}

function paintList(state) {
  const { parts, rows, next, filters } = state;
  parts.list.replaceChildren(...rows.map(listRow));
  parts.status.className = "dim";
  if (!rows.length) {
    parts.status.textContent = "No customer" +
      (filters.active ? " " + activeLabel(filters.active) : "") + ".";
  } else {
    parts.status.textContent = rows.length + (next ? "+" : "") + " shown, the latest to write first.";
  }
  parts.more.replaceChildren();
  if (next) {
    const older = node("button", null, "Older");
    older.type = "button";
    older.addEventListener("click", () => readOlder(state, older));
    parts.more.append(older);
  }
}

function paintError(status, error) {
  status.className = "bad";
  status.textContent = error.message || String(error);
}

async function readList(state) {
  const at = generation;
  try {
    const page = await read(customersUrl(state.filters, null));
    if (at !== generation) return;
    state.rows = page.customers || [];
    state.next = page.next || null;
    paintList(state);
  } catch (e) {
    if (at === generation) paintError(state.parts.status, e);
  }
}

async function readOlder(state, button) {
  const at = generation;
  button.disabled = true;
  try {
    const page = await read(customersUrl(state.filters, state.next));
    if (at !== generation) return;
    const seen = new Set(state.rows.map((r) => r.customer));
    state.rows = state.rows.concat((page.customers || []).filter((r) => !seen.has(r.customer)));
    state.next = page.next || null;
    paintList(state);
  } catch (e) {
    if (at === generation) { paintError(state.parts.status, e); button.disabled = false; }
  }
}

// ---- one customer ----

function drawCustomer(route) {
  const key = route.channel + "/" + route.subject;
  const parts = {
    head: node("div", "conv-head"),
    facts: node("div"),
    conversations: node("div"),
    status: node("p", "dim", "Reading…"),
  };
  parts.head.append(node("h2", null, key));
  main.replaceChildren(anchor("‹ back to the list", backTo, "conv-back"),
    parts.head, parts.status, parts.facts, parts.conversations);
  return { route, key, parts };
}

function paintHead(state, answer) {
  const row = answer.customer;
  const meta = node("p", "dim conv-meta");
  if (row) {
    meta.append(node("span", null, row.channel), " · wrote to ", botLinks(row.bots, state.key),
      " · ", when(row.first_at, "first "), " · ", when(row.last_at, "last "),
      " · ", node("span", null, count(row.sessions, "conversation", "conversations")));
  } else {
    meta.textContent = "The store holds facts about " + state.key + " but no conversation.";
  }
  state.parts.head.replaceChildren(node("h2", null, state.key), meta);
}

function paintFacts(state, facts) {
  const box = state.parts.facts;
  box.replaceChildren(node("h3", null, "What the bots know"));
  if (!facts.length) {
    box.append(node("p", "dim", "No fact about this customer."));
    return;
  }
  const table = node("table", "cust-facts");
  const head = node("tr");
  for (const title of ["Key", "Value", "Confidence", "Since"]) head.append(node("th", null, title));
  table.append(node("thead"));
  table.firstChild.append(head);
  const body = node("tbody");
  for (const fact of facts) {
    const tr = node("tr");
    const since = node("td");
    since.append(when(fact.valid_from));
    tr.append(node("td", "mono", fact.key), node("td", "conv-text", factText(fact.value)),
      node("td", null, typeof fact.confidence === "number" ? fact.confidence.toFixed(2) : ""), since);
    body.append(tr);
  }
  table.append(body);
  box.append(table, node("p", "dim",
    "The facts kept for this customer, read by every bot. What a flow collects inside one of " +
    "their web conversations stays with that conversation and is not listed here."));
}

function paintConversations(state, page) {
  const box = state.parts.conversations;
  const rows = page.conversations || [];
  const all = routeHash({ place: "conversations", query: { customer: state.key } });
  box.replaceChildren(node("h3", null, "Conversations"));
  if (!rows.length) {
    box.append(node("p", "dim", "No conversation."));
    return;
  }
  const list = node("ul", "conv-list");
  for (const row of rows) {
    const item = node("li", "conv-row");
    const top = node("div", "conv-top");
    // Every row is this customer's: its title, else its session id, which names the bot.
    top.append(anchor(row.title || row.session, routeHash({ place: "conversation", session: row.session }),
      "conv-name"));
    for (const badge of rowBadges(row)) top.append(node("span", "badge " + badge.tone, badge.text));
    const meta = node("div", "dim conv-meta");
    meta.append(node("span", null, row.bot || "other"), " · ", when(row.last_at),
      " · ", node("span", null, count(row.turns, "turn", "turns")));
    item.append(top, meta);
    if (row.last_text) item.append(node("div", "conv-last", row.last_text));
    list.append(item);
  }
  box.append(list, anchor(page.next ? "All their conversations ›" : "Open as a list ›", all));
}

async function readCustomer(state) {
  const at = generation;
  const { channel, subject } = state.route;
  try {
    const [answer, page] = await Promise.all([
      read(customerUrl(channel, subject)),
      read(conversationsUrl({ customer: state.key }, null, THEIR_CONVERSATIONS)),
    ]);
    if (at !== generation) return;
    paintHead(state, answer);
    paintFacts(state, Array.isArray(answer.facts) ? answer.facts : []);
    paintConversations(state, page);
    state.parts.status.textContent = "";
  } catch (e) {
    if (at === generation) paintError(state.parts.status, e);
  }
}

// ---- the place ----

// The shell has shown `route` (and drawn its placeholder): draw over it when it is ours.
function showPlace(route) {
  generation += 1;
  const place = route && route.place;
  if (place === "customers") readList(drawList(route));
  else if (place === "customer") readCustomer(drawCustomer(route));
}

window.addEventListener("ns:route", (e) => showPlace(e.detail));
// The shell showed its first place before this script loaded.
showPlace(window.nsShell && window.nsShell.route ? window.nsShell.route() : null);
