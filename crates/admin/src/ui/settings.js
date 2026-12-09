// The settings places of the shell (index.html): the bot list (#/bots), a bot's settings
// (#/bots/<id>/settings), and Shared's settings, keys and library (#/shared/...), drawn from the
// schema's sections (admin/schema.rs), each placed by view.mjs's placeOf. In a scope of its own, because flows.js shares the page and has a TOKEN, an api and an el of its own.
(() => {
// The token came in the link's fragment, which is never sent with a request; the shell has moved
// it into sessionStorage and out of the address bar.
const TOKEN = sessionStorage.getItem("ns_admin_token") || "";

const main = document.getElementById("settings-main");
let state = null;
// The place the shell shows (view.mjs, parseRoute); it says when it changes, and nothing reloads.
let route = null;
// The bot whose page is open: its sections edit that bot's [[bots]] entry. Null on every other
// place.
let chosenBot = null;
function setRoute(next) {
  route = next || null;
  chosenBot = route && route.place === "bot" ? route.bot : null;
}
setRoute(window.nsShell && window.nsShell.route ? window.nsShell.route() : null);
// The shell's pure helpers (view.mjs): where a section is drawn, and a place's address.
const view = (window.nsShell && window.nsShell.view) || {};
function placeOf(section) {
  return view.placeOf ? view.placeOf(section, (state.bots || []).length > 0) : null;
}
function hrefOf(to) { return view.routeHash ? view.routeHash(to) : "#/bots"; }
// The rest of view.mjs (a bot's settings over Shared, page plan 3e, 3f), imported here rather than
// handed on by the shell; the same module the shell loaded. Empty until load() has it, or if it
// does not load, and then the page draws as before: no key picker, no Set for this bot.
let more = {};
async function loadMore() {
  if (more.keyChoices) return;
  try { more = await import("/ui/view.mjs"); } catch (e) { more = {}; }
}
function go(to) { if (window.nsShell && window.nsShell.go) window.nsShell.go(to); }

async function api(path, body) {
  const res = await fetch(path, {
    method: body ? "POST" : "GET",
    headers: { "authorization": "Bearer " + TOKEN, "content-type": "application/json" },
    body: body ? JSON.stringify(body) : undefined,
  });
  const answered = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(answered.error || ("the server answered " + res.status));
  // Some reads answer 200 with an error in the body — a config that will
  // not parse, say. Treated as an error here rather than rendered as an
  // empty page, which would look like "there is nothing configured" and
  // invite somebody to save over what is actually there.
  if (answered.error) throw new Error(answered.error);
  return answered;
}

// A save reloads the state and redraws the page, which takes the form's own
// "saved" line with it. The line waits here, keyed by the form it belongs
// to, and that form's next drawing shows it once. A line is its text, or
// { text, tone } where tone is "ok", "warn" or "bad" (what a save did, C4).
const savedLines = {};

function savedLine(key) {
  const line = savedLines[key];
  delete savedLines[key];
  const { text, tone } = typeof line === "string" ? { text: line, tone: "ok" } : (line || {});
  return el("span", { class: text ? "msg " + (tone || "ok") : "msg" }, text || null);
}

async function reloadSaying(key, text) {
  savedLines[key] = text;
  try { await load(); } finally { delete savedLines[key]; }
}

function el(tag, attrs = {}, ...kids) {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === null || v === undefined) continue;
    if (k === "class") node.className = v;
    else if (k.startsWith("on")) node.addEventListener(k.slice(2), v);
    else if (v !== null && v !== undefined) node.setAttribute(k, v);
  }
  for (const kid of kids.flat()) {
    if (kid !== null && kid !== undefined) node.append(kid.nodeType ? kid : String(kid));
  }
  return node;
}

// What the vault knows about one variable. The vault is the fuller list —
// it holds keys nothing references yet — and the form's own list is the
// fallback for the moment before it has loaded.
function vaultEntry(name) {
  return (state.vault || []).find((s) => s.name === name)
      || (state.secrets || []).find((s) => s.name === name)
      || null;
}

// The name a new key gets, minted from what it is for: NS_LLM_API_KEY. Derived rather than
// typed, because a name invented on the spot is the one that gets misspelled the second time.
function mintName(field) {
  const purpose = field.path.replace(/_envs?$/, "").replace(/[^A-Za-z0-9]+/g, "_").toUpperCase();
  return "NS_" + purpose;
}

// A key field is a pick from the vault, not a name typed from memory. The
// list is every entry the vault holds — including ones nothing references
// yet — plus one option that mints a new name and asks for the value once.
function envNamePicker(field, value) {
  const NEW = "+new";
  // The page's own token is never a key's variable (review S3): the save refuses it, in any
  // letter case (fix review 8: Windows variable names ignore case).
  const names = (state.vault || []).map((s) => s.name)
    .filter((n) => String(n).toUpperCase() !== more.PAGE_TOKEN);
  if (value && !names.includes(value)) names.unshift(value);

  const select = el("select", { id: "f:" + field.path },
    el("option", { value: "" }, "(default: " + field.default + ")"),
    ...names.map((n) => el("option", { value: n }, n)),
    el("option", { value: NEW }, "new key…"));
  select.value = value ?? "";

  let previous = select.value;
  select.addEventListener("change", async () => {
    if (select.value !== NEW) { previous = select.value; return; }
    const name = window.prompt("Name for the new key", mintName(field));
    if (!name) { select.value = previous; return; }
    const secret = window.prompt("Its value. It is written to the vault now; Save puts the name in the config.");
    if (secret === null) { select.value = previous; return; }
    try {
      await api("/api/secret", { name: name.trim(), value: secret });
      select.append(el("option", { value: name.trim() }, name.trim()));
      select.value = name.trim();
      previous = select.value;
    } catch (e) { alert(e.message); select.value = previous; }
  });
  return select;
}

// One control, drawn for what the field says it is.
function control(field, value) {
  // A bot's key field (its Telegram token) is the key picker, which saves on its own.
  if (field.kind === "envname" && field.owner === "bot" && more.keyChoices && botRow(chosenBot)) {
    return keyField(field);
  }
  const id = "f:" + field.path;
  let input;
  if (field.kind === "envname") {
    input = envNamePicker(field, value);
  } else if (field.kind === "personaref") {
    const names = libraryOf("persona").map((e) => e.name);
    if (value && !names.includes(value)) names.unshift(value);
    input = el("select", { id },
      el("option", { value: "" }, "(default: " + field.default + ")"),
      ...names.map((n) => el("option", { value: n }, n)));
    input.value = value ?? "";
  } else if (field.kind === "modulerefs") {
    // Checkboxes rather than a list of names typed from memory: a module
    // that is not in the library is refused at the next start, and this is
    // where that mistake is cheapest to not make.
    const chosen = Array.isArray(value) ? value : [];
    const known = libraryOf("module").map((e) => e.name);
    for (const name of chosen) if (!known.includes(name)) known.push(name);
    const boxes = el("div", {},
      ...(known.length
        ? known.map((n) => {
            const box = el("input", { type: "checkbox", value: n });
            box.checked = chosen.includes(n);
            return el("label", { class: "row check" }, box, el("span", {}, n));
          })
        : [el("span", { class: "help" }, "the library has no modules yet")]));
    input = el("div", { id }, boxes);
    // A bot's list has three states (S5p): its own list, empty included, or config.toml's
    // (sent as null, which removes its key). The switch says which.
    if (field.owner === "bot") {
      const own = el("input", { type: "checkbox", "data-own": "" });
      own.checked = Array.isArray(value);
      const show = () => { boxes.hidden = !own.checked; };
      own.addEventListener("change", show);
      show();
      input.prepend(el("label", { class: "row check" }, own,
        el("span", {}, "its own list (off: Shared's, under Shared › Settings)")));
    }
  } else if (field.kind === "paragraph") {
    input = el("textarea", { id });
    input.value = value ?? "";
  } else if (field.kind === "list") {
    input = el("textarea", { id, placeholder: "one per line" });
    input.value = Array.isArray(value) ? value.join("\n") : (value ?? "");
  } else if (field.kind === "flag") {
    input = el("input", { type: "checkbox", id });
    // Unset shows its default (on for some), so a save does not write the opposite of what runs.
    input.checked = value === true || ((value === null || value === undefined) && field.default === "on");
  } else if (field.kind === "choice") {
    input = el("select", { id }, ...[""].concat(field.choices).map((c) =>
      el("option", { value: c }, c === "" ? "(default: " + field.default + ")" : c)));
    input.value = value ?? "";
  } else if (field.kind === "number") {
    input = el("input", { type: "number", id, placeholder: field.default });
    input.value = value ?? "";
  } else {
    input = el("input", { type: "text", id, placeholder: field.default });
    input.value = value ?? "";
  }
  input.dataset.path = field.path;
  input.dataset.kind = field.kind;

  // A field naming a variable says whether that variable has a value, since
  // naming one nobody exported is the likeliest mistake on this page.
  let status = null;
  if (field.kind === "envname" && value) {
    const known = vaultEntry(value);
    status = el("span", { class: "pill " + (known && known.set ? "set" : "missing") },
      known && known.set ? "value set" : "no value yet");
  }

  return el("div", { class: "field" },
    el("label", { for: id }, field.label, status ? " " : null, status),
    field.kind === "flag"
      ? el("div", { class: "row" }, input, el("span", { class: "help" }, field.help))
      : [input, field.help ? el("p", { class: "help" }, field.help) : null],
  );
}

function collect(scope) {
  const values = {};
  for (const input of scope.querySelectorAll("[data-path]")) {
    const kind = input.dataset.kind;
    if (kind === "modulerefs") {
      const own = input.querySelector("input[data-own]");
      values[input.dataset.path] = own && !own.checked ? null
        : [...input.querySelectorAll("input[type=checkbox]:not([data-own])")].filter((b) => b.checked)
          .map((b) => b.value);
    }
    else if (kind === "flag") values[input.dataset.path] = input.checked;
    else if (kind === "list") values[input.dataset.path] = input.value;
    else if (kind === "number") values[input.dataset.path] = input.value.trim();
    else values[input.dataset.path] = input.value;
  }
  return values;
}

// The sections the schema draws at `place` ("bot" or "shared", view.mjs's placeOf) among those of
// the schema's tab `name`: always, and those for a config with bots or with none (S5p).
function sectionsOn(name, place) {
  const which = (state.bots || []).length ? "bots" : "nobots";
  return (state.sections || []).filter((s) => s.tab === name &&
    (s.shown === "always" || s.shown === which) && placeOf(s) === place);
}

// A section of one bot's keys (S5p), or of config.toml's own.
function isBotSection(section) { return section.fields.some((f) => f.owner === "bot"); }
function botRow(id) { return (state.bots || []).find((b) => b.id === id) || null; }

function valuesFor(section) {
  if (section && isBotSection(section)) return (botRow(chosenBot) || {}).values || {};
  return (state.process || {}).values || {};
}
function shared() { return state.auth !== "jwt"; }

// A field the page leaves out where it is read by nothing: the shared token only under `shared`.
function fieldShown(field) {
  if (field.path === "serve.token_env") return shared();
  // With bots, a number is listed under the bot that answers it (S5p).
  if (field.path === "whatsapp.phone_number_id") return !(state.bots || []).length;
  // And a Telegram token under the bot it is (Telegram plan T5).
  if (field.path === "telegram.token_env") return !(state.bots || []).length;
  return true;
}

// What a save did, from its answer's "applied" field (one-process plan C4): the shell reads the
// live state again and words it, the same for both scripts. { text, tone }, tone "ok", "warn" or
// "bad"; `fallback` for an answer without the field.
async function whatSaveDid(out, fallback) {
  const words = window.nsShell && window.nsShell.afterSave
    ? await window.nsShell.afterSave(out).catch(() => null) : null;
  return words || { text: fallback, tone: "ok" };
}

// A saved key: what the save did, and a key exported into the process says so, since the
// exported value is the one in force, not the file's.
async function keySaved(name, out) {
  const words = await whatSaveDid(out, "Saved to the vault.");
  const known = vaultEntry(name);
  return known && known.source === "environment"
    ? { text: words.text + " " + name + " is exported into this process, so its exported value " +
        "is the one in force.", tone: "warn" }
    : words;
}

async function saveValues(section, values, key) {
  const out = isBotSection(section)
    ? await api("/api/settings", { bot: chosenBot, values })
    : await api("/api/settings", { values });
  await reloadSaying(key, await whatSaveDid(out, "Saved to " + out.saved + "."));
}

// One section with its own Save, into config.toml. Inside a connector card it is a part of the
// card (a div under an h3) rather than a card of its own.
function sectionForm(section, extra, inCard, shape) {
  const values = valuesFor(section);
  const key = "settings:" + section.tab + ":" + section.title;
  const msg = savedLine(key);
  const box = el(inCard ? "div" : "section", { class: inCard ? "part" : null },
    el(inCard ? "h3" : "h2", {}, section.title, " ",
      el("span", { class: "pill" },
        isBotSection(section) ? chosenBot + "'s entry in config.toml" : "config.toml")),
    section.note ? el("p", { class: "note" }, section.note) : null,
    extra || null,
    ...section.fields.filter(fieldShown).map((f) => noted(control(f, values[f.path]), fieldNote(f, section))));
  box.append(el("div", { class: "row" },
    el("button", { class: "do", onclick: async () => {
      msg.className = "msg"; msg.textContent = "Saving…";
      try { await saveValues(section, shape ? shape(collect(box)) : collect(box), key); }
      catch (e) { msg.className = "msg bad"; msg.textContent = e.message; }
    } }, "Save"),
    msg));
  return box;
}

// The one Persona control: a shared persona from the library, or text of its own. Each choice
// clears the other key, so a file never holds both; if one does by hand, the loader lets its own
// text win over the shared one.
function personaSection(section) {
  const values = valuesFor(section);
  const key = "persona:";
  const msg = savedLine(key);
  const names = libraryOf("persona").map((e) => e.name);
  const ref = values["library.persona"];
  if (ref && !names.includes(ref)) names.unshift(ref);
  const own = values["persona.text"];
  let mode = own ? "own" : ref ? "shared" : "own";

  const pick = el("select", {}, ...names.map((n) => el("option", { value: n }, n)));
  pick.value = ref || names[0] || "";
  const text = el("textarea", { class: "tall", placeholder: "What the agent is, in its own words." });
  text.value = own ?? "";
  const modes = [
    ["shared", "a shared persona"],
    ["own", "its own text"],
  ];
  const radios = el("div", { class: "switch" }, ...modes.map(([value, label]) => {
    const radio = el("input", { type: "radio", name: "persona-mode", value });
    radio.checked = value === mode;
    radio.addEventListener("change", () => { mode = value; show(); });
    return el("label", {}, radio, label);
  }));
  const sharedPart = el("div", { class: "field" },
    names.length ? pick : el("p", { class: "help" }, "The library has no personas yet: add one below."),
    el("p", { class: "help" }, "An edit to it below reaches every bot naming it."));
  const ownPart = el("div", { class: "field" }, text);
  function show() {
    sharedPart.hidden = mode !== "shared";
    ownPart.hidden = mode !== "own";
  }
  show();
  return el("section", {},
    el("h2", {}, section.title, " ",
      el("span", { class: "pill" }, "config.toml")),
    el("p", { class: "note" }, section.note),
    radios, sharedPart, ownPart,
    el("p", { class: "help" },
      "If a file names a shared persona and also writes its own text, its own text wins."),
    el("div", { class: "row" },
      el("button", { class: "do", onclick: async () => {
        const values = mode === "shared"
          ? { "library.persona": pick.value, "persona.text": null }
          : { "library.persona": null, "persona.text": text.value };
        msg.className = "msg"; msg.textContent = "Saving…";
        try { await saveValues(section, values, key); }
        catch (e) { msg.className = "msg bad"; msg.textContent = e.message; }
      } }, "Save"),
      msg));
}

// The bots config.toml lists (S5p): one row each, with Rename and Remove, and Add below. Each
// asks in words first where something is left behind.
function botsSection() {
  const bots = state.bots || [];
  const said = el("p", { class: "help" });
  const fail = (e) => { said.className = "msg bad"; said.textContent = e.message; };
  const page = (id) => ({ place: "bot", bot: id, part: "settings" });
  const rows = bots.map((b) => el("tr", { onclick: () => go(page(b.id)) },
    el("td", {}, el("div", {}, el("a", { href: hrefOf(page(b.id)) }, b.name || b.id)),
      b.name ? el("div", { class: "help mono" }, b.id) : null,
      b.problem ? el("div", { class: "msg bad" }, b.problem) : null,
      b.flow_warning ? el("div", { class: "help sharing" }, b.flow_warning) : null),
    liveCell(b.id),
    overviewCell(b.id),
    el("td", {}, b.model || "—"),
    el("td", {}, b.reach.length ? b.reach.join(", ")
      : el("span", { class: "pill missing" }, "nothing reaches it")),
    el("td", {}, el("div", { class: "row" },
      el("button", { class: "quiet", onclick: async (e) => {
        e.stopPropagation();
        const name = window.prompt("A name for " + b.id + ", shown on this page only. " +
          "Its id stays " + b.id + ": it names its files, conversations and tokens.", b.name || "");
        if (name === null) return;
        try { await api("/api/settings", { bot: b.id, values: { name } }); await load(); }
        catch (err) { fail(err); }
      } }, "Rename"),
      el("button", { class: "quiet", onclick: async (e) => {
        e.stopPropagation();
        const own = Object.keys(b.values || {}).filter((k) => b.values[k] !== null);
        const ok = window.confirm("Remove " + b.id + "? Its entry leaves config.toml" +
          (own.length ? ", and with it its own settings (" + own.join(", ") + "), which adding " +
            b.id + " again does not bring back" : "") + ". Its learned " +
          "rules, its ledger, bots/" + b.id + "/ and its conversations stay on disk, and adding " +
          b.id + " again picks them up. A running ns-app serve stops it once its turns in " +
          "flight finish; messages for it after that wait in the inbox.");
        if (!ok) return;
        try {
          const out = await api("/api/bot/remove", { id: b.id });
          const words = await whatSaveDid(out, "");
          savedLines["bots"] = { tone: words.tone, text: "Removed " + b.id + "; left on disk: " +
            out.left_on_disk.join("; ") +
            ((out.settings_gone || []).length ? ". Gone with its entry: " + out.settings_gone.join(", ") : "") +
            (words.text ? ". " + words.text : "") };
          await load();
        } catch (err) { fail(err); }
      } }, "Remove")))));
  const newId = el("input", { type: "text", placeholder: bots.length ? "new bot id, e.g. returns" : "local" });
  const msg = savedLine("bots");
  return el("section", {},
    el("h2", {}, "Bots"),
    el("p", { class: "note" },
      "The bots config.toml runs, one [[bots]] entry each. Click a row to open that bot: its " +
      "settings, its flows, its conversations. Every bot starts from Shared's settings."),
    state.botsWarning ? el("p", { class: "help sharing" }, state.botsWarning) : null,
    el("table", { class: "pick" }, el("thead", {}, el("tr", {},
        el("th", {}, "Bot"), el("th", {}, "Now"), el("th", {}, "Conversations"), el("th", {}, "Model"),
        el("th", {}, "Reached by"),
        el("th", {}, ""))),
      el("tbody", {}, ...(rows.length ? rows : [localRow()]))),
    el("div", { class: "row", style: "margin-top:14px" }, newId,
      el("button", { class: "quiet", onclick: async () => {
        const id = newId.value.trim() || (bots.length ? "" : "local");
        if (!id) return;
        if (!bots.length) {
          const ok = window.confirm("The first bot turns config.toml from the one bot local into " +
            "a list. local's learned rules and ledger are not read by " + id + ", which keeps " +
            "its own; local's conversations are learned from only by a bot called local (empty " +
            "id: local). A WhatsApp number moves into the bot. An id cannot change later.");
          if (!ok) return;
        }
        try {
          const out = await api("/api/bot", { id });
          if (out.leaves_behind) savedLines["bots"] = "Added " + id + "; left behind: " + out.leaves_behind.join("; ");
          await load();
          go(page(id));
        } catch (e) { fail(e); }
      } }, "Add a bot")),
    msg, said,
    el("p", { class: "help" }, "An id is letters, digits, - and _, and never changes; " +
      "Rename changes the name this page shows."));
}

// With no [[bots]], the list's one row: local, which config.toml's own settings make.
function localRow() {
  const page = { place: "bot", bot: "local", part: "settings" };
  return el("tr", { onclick: () => go(page) },
    el("td", {}, el("div", {}, el("a", { href: hrefOf(page) }, "local")),
      el("div", { class: "help" }, "config.toml lists no bot, so it runs this one")),
    liveCell("local"),
    overviewCell("local"),
    el("td", {}, "—"),
    el("td", {}, "config.toml's connectors"),
    el("td", {}));
}

// A bot's state now, from the live state the shell reads (/api/live), kept up to date in place
// (liveCells) so a read every few seconds does not redraw what is being typed.
function liveText(id) {
  const live = window.nsShell && window.nsShell.live ? window.nsShell.live() : null;
  if (!live) return ["", ""];
  if (live.kind === "standalone") return ["not run by this page", ""];
  if (live.kind === "page_only") return ["not started", "bad"];
  if (live.kind === "starting") return ["starting", "warn"];
  const row = (Array.isArray(live.bots) ? live.bots : []).find((b) => b.bot === id);
  if (!row) return ["not running", ""];
  if (row.state === "running") return ["running", "ok"];
  if (row.state === "restarting") return ["restarting", "warn"];
  return [row.serving ? "refused; the old version serves" : "refused", "bad"];
}
function liveCell(id, tag) {
  const cell = el(tag || "td", { "data-live": id });
  fillLive(cell);
  return cell;
}
function fillLive(cell) {
  const [text, tone] = liveText(cell.dataset.live);
  cell.textContent = text || "—";
  cell.className = tone ? "msg " + tone : "";
}
function liveCells() {
  for (const cell of main.querySelectorAll("[data-live]")) fillLive(cell);
}

// Each bot's conversations active now and messages waiting (/api/overview, page plan 3k), read
// apart from the settings: without a store (ns-app admin with no ns.sqlite) it answers 503, and the
// settings still draw. Kept up to date in place, as the live cells are. Null until the first read.
let overview = null;
async function readOverview() {
  try { overview = await api("/api/overview"); }
  catch (e) { overview = { error: e.message }; }
  overviewCells();
}
function overviewCell(id) {
  const cell = el("td", { "data-overview": id });
  fillOverview(cell);
  return cell;
}
function fillOverview(cell) {
  const id = cell.dataset.overview;
  cell.removeAttribute("title");
  if (!overview) { cell.replaceChildren("…"); return; }
  const row = overview.error ? null : (overview.bots || []).find((b) => b.bot === id);
  if (!row) {
    cell.replaceChildren("—");
    if (overview.error) cell.title = overview.error;
    return;
  }
  const minutes = overview.active_minutes || 30;
  const list = { place: "bot", bot: id, part: "conversations", query: { active: String(minutes) } };
  const parts = [el("a", { href: hrefOf(list), onclick: (e) => e.stopPropagation(),
    title: "conversations with a message in the last " + minutes + " min" }, row.active + " active")];
  if (row.waiting) {
    parts.push(el("div", { class: "msg warn", title: "messages in the inbox not yet answered" },
      row.waiting + " waiting"));
  }
  cell.replaceChildren(...parts);
}
function overviewCells() {
  for (const cell of main.querySelectorAll("[data-overview]")) fillOverview(cell);
}
// Read again every 10 seconds while the home is on screen.
setInterval(() => {
  if (route && route.place === "bots" && document.visibilityState === "visible" &&
    !document.getElementById("settings-app").hidden) readOverview();
}, 10000);

// #/bots: the page's home.
function botsHome() {
  return el("div", {}, botsSection());
}

// #/bots/<id>/settings: the sections of the bot's own keys (with no [[bots]], local's: the old Bot
// tab's, written into config.toml).
function botPage() {
  const hasBots = (state.bots || []).length > 0;
  const row = botRow(chosenBot);
  if (hasBots ? !row : chosenBot !== "local") {
    return el("section", {},
      el("h2", {}, "No bot " + chosenBot),
      el("p", { class: "note" }, "config.toml lists no bot with this id."),
      el("a", { href: hrefOf({ place: "bots" }) }, "All bots"));
  }
  const head = row
    ? el("section", {},
        el("h2", {}, row.name || row.id, " ", row.name ? el("span", { class: "pill" }, row.id) : null),
        el("p", { class: "note" }, "Now: ", liveCell(row.id, "span"), " · model " + (row.model || "—") +
          " · reached by " + (row.reach.length ? row.reach.join(", ") : "nothing")),
        row.problem ? el("p", { class: "msg bad" }, row.problem) : null,
        row.flow_warning ? el("p", { class: "help sharing" }, row.flow_warning) : null,
        el("p", { class: "help" }, "Every setting not here is Shared's, the same for every bot."))
    : el("div", { class: "banner" }, "config.toml lists no bot, so it runs one, local, made " +
        "from config.toml's own settings: these are written there.");
  return el("div", {}, head,
    ...(row ? overrideSections().map(overrideSection) : []),
    ...sectionsOn("bot", "bot").map((s) =>
      s.fields.some((f) => f.path === "library.persona") ? personaSection(s) : sectionForm(s)));
}

// #/shared/settings: the defaults every bot starts from, how messages reach the bots, and the
// process's own settings.
function sharedSettings() {
  const defaults = sectionsOn("bot", "shared");
  return el("div", {},
    el("div", { class: "banner" },
      (state.bots || []).length
        ? "Shared: the defaults every bot starts from, in config.toml's own tables. A bot takes " +
          "these unless its [[bots]] entry sets its own."
        : "Shared: config.toml's own settings, which make its one bot, local."),
    ...defaults.map((s) => sectionForm(s)),
    connectorsTab(),
    advancedTab());
}

// #/shared/library: the personas and modules the bots name.
function libraryPage() {
  return el("div", {},
    el("h2", { class: "chosen-name" }, "Shared personas and modules"),
    libraryEditor());
}

// The cards a person opened with "Set up", kept across the redraw a save causes.
const opened = new Set();

// The variable a key field names as the config reads it: its value, else its default when the
// default is a variable name (NS_SERVE_TOKEN) rather than a word ("unset").
function keyNameOf(field, values) {
  const value = (values[field.path] || "").trim();
  if (value) return value;
  return /^[A-Z][A-Z0-9_]*$/.test(field.default || "") ? field.default : null;
}

function keyIsSet(name) {
  const known = vaultEntry(name);
  return !!(known && known.set);
}

// One key in a card: its name, set or not, and a field to give it a value. The value goes to the
// vault (/api/secret, as on the Keys tab) and is never sent back.
function keySetter(name, what) {
  const key = "key:" + name;
  const msg = savedLine(key);
  const set = keyIsSet(name);
  const input = el("input", { type: "password", placeholder: set ? "replace it" : "paste the value" });
  const save = async () => {
    if (!input.value) return;
    msg.className = "msg"; msg.textContent = "Saving…";
    try {
      const out = await api("/api/secret", { name, value: input.value });
      input.value = "";
      await reloadSaying(key, await keySaved(name, out));
    } catch (e) { msg.className = "msg bad"; msg.textContent = e.message; }
  };
  input.addEventListener("keydown", (e) => { if (e.key === "Enter") save(); });
  return el("div", { class: "keyrow" },
    el("span", { class: "mono" }, name),
    el("span", { class: "pill " + (set ? "set" : "missing") }, set ? "set" : "not set"),
    what ? el("span", { class: "help" }, what) : null,
    input,
    el("button", { class: "quiet", onclick: save }, "Save"),
    msg);
}

// off: not configured; missing: configured, but a key it names has no value; ready.
const STATUS = {
  off: ["pill", "off"],
  missing: ["pill missing", "missing a key"],
  ready: ["pill set", "ready"],
};

function statusOf(configured, keys) {
  if (!configured) return "off";
  return keys.every((k) => keyIsSet(k.name)) ? "ready" : "missing";
}

// One connector: a header with its status; collapsed to the header and "Set up" while it is off
// and nobody has opened it, open otherwise.
function card(name, status, summary, keys, ...parts) {
  const [pillClass, pillText] = STATUS[status];
  const head = el("div", { class: "card-head" },
    el("h2", {}, name), el("span", { class: pillClass }, pillText));
  if (status === "off" && !opened.has(name)) {
    return el("section", { class: "card" }, head,
      el("p", { class: "note" }, summary),
      el("button", { class: "quiet", onclick: () => { opened.add(name); render(); } }, "Set up"));
  }
  return el("section", { class: "card" }, head,
    el("div", { class: "card-body" },
      el("p", { class: "note" }, summary),
      keys.length
        ? el("div", { class: "part" }, el("h3", {}, "Keys"),
            ...keys.map((k) => keySetter(k.name, k.what)))
        : null,
      ...parts));
}

// The vault's references whose path starts with `prefix`: what the survey resolved, as the
// runtime would.
function resolvedRefs(prefix) {
  const seen = new Set();
  return (state.vault || []).flatMap((s) => s.referenced_by || [])
    .filter((r) => r.path.startsWith(prefix))
    .filter((r) => !seen.has(r.name) && seen.add(r.name));
}

// A section whose address is cleared is removed whole: every path under `prefix` is sent empty,
// flags included, so no half section is left for startup to refuse. Only when the file had an
// address to clear.
function clearedWith(values, saved, addressPath, prefix) {
  if ((values[addressPath] || "").trim()) return values;
  if (!(saved[addressPath] || "").trim()) return values;
  const out = { ...values };
  for (const path of Object.keys(out)) if (path.startsWith(prefix)) out[path] = null;
  return out;
}

// The key fields of a section that name a variable, as { name, what }.
function keysOf(section) {
  const values = valuesFor(section);
  return section.fields
    .filter((f) => f.kind === "envname" && fieldShown(f))
    .map((f) => ({ name: keyNameOf(f, values), what: f.label }))
    .filter((k) => k.name);
}

function connectorsTab() {
  const sections = sectionsOn("connectors", "shared");
  const used = new Set();
  const sectionWith = (path) => {
    const found = sections.find((s) => s.fields.some((f) => f.path === path)) || null;
    if (found) used.add(found);
    return found;
  };
  const cards = [];

  // The socket: `serve.listen` has a default, so `ns-app serve` always opens it.
  const socket = sectionWith("serve.listen");
  if (socket) {
    const keys = keysOf(socket);
    cards.push(card("Socket", statusOf(true, keys),
      "One JSON object per line, for a desktop app or a script. Always open: its address " +
      "has a default." + (shared() ? "" :
        " Under jwt each client signs a token with the signing keys under Credentials below, not a shared token."),
      keys, sectionForm(socket, null, true)));
  }

  // Web chat: never opened while `http.listen` is empty.
  const web = sectionWith("http.listen");
  if (web) {
    const on = !!(valuesFor(web)["http.listen"] || "").trim();
    cards.push(card("Web chat", statusOf(on, []),
      "The HTTP endpoint: web chat windows, one-shot requests and platform webhooks. Off " +
      "while it has no address to listen on.",
      [], sectionForm(web, null, true)));
  }

  // WhatsApp: the account and the endpoint, one card, each part with its own Save.
  const account = sectionWith("whatsapp.phone_number_id");
  const endpoint = sectionWith("http.whatsapp_verify_token_env");
  if (account || endpoint) {
    const on = !!account && !!(valuesFor(account)["whatsapp.phone_number_id"] || "").trim();
    const keys = (account ? keysOf(account) : []).concat(endpoint ? keysOf(endpoint) : []);
    const noVerify = endpoint && !keysOf(endpoint).length;
    cards.push(card("WhatsApp", statusOf(on, keys),
      "Off while no business phone number id is set. The account and the endpoint deliveries " +
      "arrive on are config.toml's; each part has its own Save.",
      keys,
      noVerify ? el("p", { class: "help" },
        "No verify token variable is named yet: pick one under the endpoint for Meta's " +
        "one-off verification.") : null,
      account ? sectionForm(account, null, true) : null,
      endpoint ? sectionForm(endpoint, null, true) : null));
  }

  // Product data: on while the survey resolved config.toml's [datastore], which is when the vault
  // names its keys; the keys are the resolved ones.
  const data = sectionWith("datastore.url");
  if (data) {
    const resolved = resolvedRefs("datastore.");
    const keys = resolved.length
      ? resolved.map((r) => ({ name: r.name, what: r.used_for }))
      : keysOf(data).filter((k) => k.name);
    const own = !!(valuesFor(data)["datastore.url"] || "").trim();
    if (own && !resolved.length) opened.add("Product data");
    cards.push(card("Product data", statusOf(resolved.length > 0, keys),
      "The catalogue the bots search. Off while it has no index service address" +
      (own && !resolved.length ? "; this one does not check yet, and Save says why." : "."),
      keys,
      sectionForm(data, null, true, (values) => clearedWith(values, valuesFor(data), "datastore.url", "datastore."))));
  }

  // The pointer: on while a [pointer] section names its token.
  const pointer = sectionWith("pointer.addr");
  const pointerRef = resolvedRefs("pointer.token_env")[0] || null;
  const pointerKeys = pointerRef ? [{ name: pointerRef.name, what: "the pointer agent's token" }] : [];
  cards.push(card("Pointer", statusOf(!!pointerRef, pointerKeys),
    "The pointer agent on another machine, offered as tools. Off while no [pointer] section " +
    "names its address.",
    pointerKeys,
    pointer ? sectionForm(pointer, null, true,
      (values) => clearedWith(values, valuesFor(pointer), "pointer.addr", "pointer.")) : null));

  return el("div", {},
    el("div", { class: "banner" },
      "How messages reach the bots. The socket, the web chat endpoint and the WhatsApp account " +
      "are config.toml's, shared by every bot. A key field names a variable; its value is set in " +
      "the card or under Shared › Keys, never shown."),
    ...cards,
    // Anything the schema adds to this tab that no card draws yet, as a plain section.
    ...sections.filter((s) => !used.has(s)).map((s) => sectionForm(s)));
}


function advancedTab() {
  const drawn = sectionsOn("advanced", "shared").filter((s) => {
    // The signing keys are read only under jwt.
    if (s.fields.some((f) => f.path.startsWith("auth."))) return !shared();
    return true;
  });
  return el("div", {},
    ...drawn.map((s) => sectionForm(s,
      s.fields.some((f) => f.path === "library.flow") && valuesFor(s)["library.flow"]
        ? el("p", { class: "help sharing" }, "Set: \"" + valuesFor(s)["library.flow"] +
            "\". Clear the field and save to remove it.")
        : null)));
}

// Where a variable is named: the config path that names it.
function whereNamed(use) {
  return use.path;
}


function keysTab() {
  const entries = state.vault || [];
  const rows = entries.map((s) => {
    const input = el("input", { type: "password", placeholder: s.set ? "replace it" : "paste the value" });
    const key = "vault:" + s.name;
    const msg = savedLine(key);
    const save = async () => {
      if (!input.value) return;
      msg.className = "msg"; msg.textContent = "Saving…";
      try {
        const out = await api("/api/secret", { name: s.name, value: input.value });
        input.value = "";
        await reloadSaying(key, await keySaved(s.name, out));
      } catch (e) { msg.className = "msg bad"; msg.textContent = e.message; }
    };
    input.addEventListener("keydown", (e) => { if (e.key === "Enter") save(); });
    return el("tr", {},
      el("td", {}, el("div", { class: "mono" }, s.name),
        el("div", { class: "help" }, s.used_for.join(" · "))),
      el("td", {},
        (s.referenced_by || []).length
          ? el("div", {}, ...s.referenced_by.map((u) =>
              el("div", { class: "help mono" }, whereNamed(u))))
          : el("span", { class: "pill" }, "not used yet")),
      el("td", {},
        el("span", { class: "pill " + (s.set ? "set" : "missing") },
          s.set ? (s.source === "environment" ? "exported" : "set") : "missing"),
        s.source === "environment"
          ? el("p", { class: "help" }, "exported into this process, so the file is not what is in force")
          : null),
      el("td", {}, el("div", { class: "row" }, input,
        el("button", { class: "quiet", onclick: save }, "Save"),
        s.source === "file"
          ? el("button", { class: "quiet", onclick: async () => {
              try { await api("/api/secret/remove", { name: s.name }); await load(); }
              catch (e) { alert(e.message); }
            } }, "Remove")
          : null), msg),
    );
  });

  const mint = el("input", { type: "text", placeholder: "NS_SOMETHING" });
  const mintValue = el("input", { type: "password", placeholder: "the value" });
  const mintMsg = el("span", { class: "msg" });

  return el("div", {},
    el("div", { class: "banner" },
      "Values for the variables the config names. They are written to " +
      (state.secretsFile || ".env") + " beside the config, never into config.toml, and " +
      "never sent back to this page — it is told only whether each one is set. " +
      "Anything already exported into the process wins over the file."),
    el("section", {},
      el("h2", {}, "Keys"),
      el("p", { class: "note" },
        "Every variable your configuration names, and every one the file holds that " +
        "nothing names yet. A key minted here can be picked on any key field."),
      rows.length
        ? el("table", {}, el("thead", {}, el("tr", {},
            el("th", {}, "Variable"), el("th", {}, "Used by"),
            el("th", {}, "Status"), el("th", {}, "Value"))),
            el("tbody", {}, ...rows))
        : el("p", { class: "help" }, "Nothing is named yet."),
      el("div", { class: "row", style: "margin-top:14px" }, mint, mintValue,
        el("button", { class: "quiet", onclick: async () => {
          if (!mint.value.trim() || !mintValue.value) return;
          mintMsg.className = "msg"; mintMsg.textContent = "Saving…";
          try {
            await api("/api/secret", { name: mint.value.trim(), value: mintValue.value });
            mint.value = ""; mintValue.value = "";
            await load();
          } catch (e) { mintMsg.className = "msg bad"; mintMsg.textContent = e.message; }
        } }, "Add a key")),
      el("p", { class: "help" },
        "Adding one before a setting names it is fine — it is listed as not used yet " +
        "until something names it."),
      mintMsg));
}

function libraryOf(kind) {
  return (state.library || []).filter((e) => e.kind === kind);
}

// One shared thing, with its readers above the editor rather than below it.
// H4: an edit here reaches every bot naming it, and the page has to say
// which ones before the save, not after.
function libraryEntry(entry) {
  const area = el("textarea", { class: "tall" });
  area.value = entry.text;
  const key = "library:" + entry.kind + ":" + entry.name;
  const msg = savedLine(key);

  const save = async () => {
    if (entry.used_by.length > 1) {
      const ok = window.confirm(
        "This " + entry.kind + " is used by " + entry.used_by.join(", ") +
        ".\n\nSaving changes it for all of them. Continue?");
      if (!ok) return;
    }
    msg.className = "msg"; msg.textContent = "Saving…";
    try {
      const out = await api("/api/library", { kind: entry.kind, name: entry.name, text: area.value });
      await reloadSaying(key, await whatSaveDid(out, "Saved."));
    } catch (e) { msg.className = "msg bad"; msg.textContent = e.message; }
  };

  return el("section", {},
    el("h2", {}, el("span", { class: "mono" }, entry.name),
      entry.kind === "module" && entry.components !== null
        ? el("span", { class: "pill" }, entry.components + " tool" +
            (entry.components === 1 ? "" : "s"))
        : null),
    entry.used_by.length
      ? el("p", { class: "note" + (entry.used_by.length > 1 ? " help sharing" : "") },
          "Used by " + entry.used_by.join(", ") +
          (entry.used_by.length > 1
            ? " — an edit here changes it for all of them."
            : "."))
      : el("p", { class: "note" }, "Nothing uses this yet."),
    entry.overridden_by.length
      ? el("p", { class: "help sharing" },
          entry.overridden_by.join(", ") + " name it but write their own persona, so " +
          "this text does not reach them.")
      : null,
    entry.problem ? el("p", { class: "msg bad" }, entry.problem) : null,
    area,
    el("div", { class: "row", style: "margin-top:10px" },
      el("button", { class: "do", onclick: save }, "Save"), msg));
}

function libraryEditor() {
  const name = el("input", { type: "text", placeholder: "new name, e.g. support-brief" });
  const kind = el("select", {},
    el("option", { value: "persona" }, "persona"),
    el("option", { value: "module" }, "module"));

  return el("div", {},
    el("p", { class: "note" },
      "Shared things, referenced by name and never copied: personas/ is prose, " +
      "modules/ is files of tools. A bot names what it uses, and a name that is not " +
      "here is refused at startup rather than skipped, so a bot never quietly runs " +
      "without the persona it asked for."),
    ...(state.library || []).map(libraryEntry),
    el("section", {},
      el("h2", {}, "Add something"),
      el("p", { class: "note" },
        "A persona is prose. A module is the same [[http_component]] entries you would " +
        "otherwise paste into a config, and is checked before it is written."),
      el("div", { class: "row" }, kind, name,
        el("button", { class: "quiet", onclick: async () => {
          if (!name.value.trim()) return;
          const starter = kind.value === "module"
            ? "[[http_component]]\nname = \"\"\ndescription = \"\"\nurl = \"\"\n" +
              "side_effect = \"Pure\"\nargs_schema = { type = \"object\" }\n"
            : "";
          try {
            await api("/api/library",
              { kind: kind.value, name: name.value.trim(), text: starter, fresh: true });
            name.value = "";
            await load();
          } catch (e) { alert(e.message); }
        } }, "Create"))));
}

// ---- A bot's settings over Shared (page plan 3e, 3f) ----

// A field of config.toml's own tables, by path: Shared's side of a bot's setting.
function sharedField(path) {
  for (const s of state.sections || []) {
    const found = s.fields.find((f) => f.owner === "config" && f.path === path);
    if (found) return found;
  }
  return null;
}
function sharedValue(path) { return ((state.process || {}).values || {})[path]; }
// Shared's value of `path` in words: "openrouter", "on", "default: 6".
function sharedSays(path) {
  const field = sharedField(path);
  return field && more.valueText ? more.valueText(field, sharedValue(path)) : "";
}

// A field's control with a line under it, when there is one.
function noted(node, note) {
  if (note) node.append(note);
  return node;
}

// The line under a field: on a bot's page, the Shared value its own key stands in for; on Shared,
// which bots set their own value (/api/state's overrides).
function fieldNote(field, section) {
  if (isBotSection(section)) {
    const said = field.shared && chosenBot ? sharedSays(field.shared) : "";
    return said ? el("p", { class: "help" }, "Left empty, it takes Shared's: " + said + ".") : null;
  }
  const text = more.overrideText ? more.overrideText((state.overrides || {})[field.path]) : "";
  return text ? el("p", { class: "help sharing" }, text + ".") : null;
}

// The Shared fields a bot may set for itself (view.mjs's fieldPlace "both"), in a Shared section.
function overrideFields(section) {
  return section.fields.filter((f) => view.fieldPlace && view.fieldPlace(f) === "both" && fieldShown(f));
}

// The Shared sections holding such fields, drawn on a bot's page with those fields alone.
function overrideSections() {
  return (state.sections || []).filter((s) => s.shown !== "nobots" && !isBotSection(s) &&
    overrideFields(s).length);
}

function overrideSection(section) {
  const fields = overrideFields(section);
  const account = fields.some((f) => more.isAccountPath && more.isAccountPath(f.path));
  return el("section", {},
    el("h2", {}, section.title, " ",
      el("span", { class: "pill" }, "Shared's, or " + chosenBot + "'s own")),
    el("p", { class: "note" }, "Each takes Shared's value until it is set for this bot. A value " +
      "set here is written in " + chosenBot + "'s entry in config.toml and changes " + chosenBot +
      " alone; Reset to shared takes it out again."),
    account ? el("p", { class: "help" }, "Provider, endpoint and key are one account: Reset to " +
      "shared on any of them resets all of them. NS_PROVIDER and NS_MODEL, when exported, still " +
      "override every bot.") : null,
    ...fields.map((f) => (more.KEY_PATHS || []).includes(f.path) && more.keyChoices
      ? keyField(f) : overrideRow(f)));
}

// One Shared field on a bot's page: Shared's value and Set for this bot, or the bot's own value,
// marked, with Reset to shared (a save of null, which takes the key out of the entry).
function overrideRow(field) {
  const own = ((botRow(chosenBot) || {}).own || {})[field.path];
  const isOwn = own !== null && own !== undefined;
  const key = "override:" + field.path;
  const msg = savedLine(key);
  const box = el("div", { "data-override": field.path });
  const send = async (values, reset) => {
    msg.className = "msg"; msg.textContent = "Saving…";
    try {
      const out = await api("/api/settings", { bot: chosenBot, values });
      const words = await whatSaveDid(out, reset ? "Reset to shared." : "Saved for " + chosenBot + ".");
      const gone = reset && (out.reset || []).length
        ? " Reset to shared: " + out.reset.join(", ") + "." : "";
      await reloadSaying(key, { text: words.text + gone, tone: words.tone });
    } catch (e) { msg.className = "msg bad"; msg.textContent = e.message; }
  };
  function draw(editing) {
    const shared = "Shared's: " + sharedSays(field.path);
    if (!isOwn && !editing) {
      box.replaceChildren(el("div", { class: "field" },
        el("label", {}, field.label, " ", el("span", { class: "pill" }, "shared")),
        el("p", { class: "help" }, shared),
        el("div", { class: "row" },
          el("button", { class: "quiet", onclick: () => draw(true) }, "Set for this bot"), msg)));
      return;
    }
    // The control opens filled with the bot's own value, or with Shared's to start from.
    const ctl = control(field, isOwn ? own : sharedValue(field.path));
    const label = ctl.querySelector("label");
    if (label) {
      label.append(" ", el("span", { class: isOwn ? "pill set" : "pill" },
        isOwn ? "this bot's" : "setting it for this bot"));
    }
    box.replaceChildren(ctl, el("p", { class: "help" }, shared),
      el("div", { class: "row" },
        el("button", { class: "do", onclick: () => send(collect(box), false) }, "Save"),
        isOwn
          ? el("button", { class: "quiet", onclick: () => send({ [field.path]: null }, true) },
              "Reset to shared")
          : el("button", { class: "quiet", onclick: () => draw(false) }, "Cancel"),
        msg));
  }
  draw(false);
  return box;
}

// A bot's key field (page plan 3e): Shared's default (none for Telegram), a saved variable, or a
// key pasted now, which POST /api/bot/key saves as a variable named for this bot. The lists are
// view.mjs's keyChoices; each choice is saved with its own button, apart from its section's Save.
function keyField(field) {
  const path = field.path;
  const choices = more.keyChoices(path, chosenBot, botRow(chosenBot), state.vault || []);
  const { current, fallback } = choices;
  const key = "botkey:" + path;
  const msg = savedLine(key);
  const PASTE = "+paste";
  const setWord = (v) => (v.set ? "set" : "not set");
  const none = path === "telegram_token_env" ? "none: " + field.default : "Shared's: " + field.default;
  const select = el("select", { id: "k:" + path },
    el("option", { value: "" }, fallback ? more.keyText(fallback) : none),
    ...choices.saved.map((s) => el("option", { value: s.name }, s.name + " · " + setWord(s))),
    el("option", { value: PASTE }, "paste a new key…"));
  const chosen = current.kind === "own" ? current.name : "";
  select.value = chosen;
  const pasted = el("input", { type: "password", placeholder: "paste the key", autocomplete: "off" });
  const use = el("button", { class: "do" });
  const show = () => {
    pasted.hidden = select.value !== PASTE;
    use.hidden = select.value === chosen;
    use.textContent = select.value === PASTE ? "Save key" : "Use";
  };
  select.addEventListener("change", show);
  const apply = async () => {
    msg.className = "msg"; msg.textContent = "Saving…";
    try {
      if (select.value === PASTE) {
        if (!pasted.value.trim()) { msg.textContent = "Paste the key first."; return; }
        const out = await api("/api/bot/key", { bot: chosenBot, path, value: pasted.value });
        pasted.value = "";
        const words = await whatSaveDid(out, "Saved.");
        await reloadSaying(key, { text: "Saved as " + out.name + ". " + words.text, tone: words.tone });
      } else {
        const out = await api("/api/settings", { bot: chosenBot, values: { [path]: select.value || null } });
        const words = await whatSaveDid(out, "Saved.");
        const gone = (out.reset || []).length ? " Reset to shared: " + out.reset.join(", ") + "." : "";
        await reloadSaying(key, { text: words.text + gone, tone: words.tone });
      }
    } catch (e) { msg.className = "msg bad"; msg.textContent = e.message; }
  };
  use.addEventListener("click", apply);
  pasted.addEventListener("keydown", (e) => { if (e.key === "Enter") apply(); });
  show();
  const own = current.kind === "own";
  const now = current.kind === "none" ? none : more.keyText(current);
  const reset = own && path === "llm.api_key_env"
    ? el("button", { class: "quiet", onclick: () => { select.value = ""; apply(); } }, "Reset to shared")
    : null;
  return el("div", { class: "field" },
    el("label", { for: "k:" + path }, field.label, " ",
      el("span", { class: own ? "pill " + (current.set ? "set" : "missing") : "pill" },
        own ? "this bot's" : current.kind === "shared" ? "shared"
          : current.kind === "provider" ? "its provider's" : "none")),
    el("p", { class: "help" }, now),
    el("div", { class: "row" }, select, pasted, use, reset),
    el("p", { class: "help" }, field.help + " A key pasted here is saved to " +
      (state.secretsFile || ".env") + " as a variable named for " + chosenBot +
      ", and never shown again." + (reset ? " Shared's resets this bot's whole account." : "")),
    msg);
}

// The screen of the place shown; nothing for a place another part of the page draws (the editor,
// conversations, customers).
function screen() {
  const place = route && route.place;
  const part = route && route.part;
  if (place === "bots") return botsHome();
  if (place === "bot" && part === "settings") return botPage();
  if (place === "shared" && part === "settings") return sharedSettings();
  if (place === "shared" && part === "keys") return keysTab();
  if (place === "shared" && part === "library") return libraryPage();
  return null;
}

// Draws the place shown; true when it is one of these.
function render() {
  const drawn = screen();
  if (drawn) main.replaceChildren(drawn);
  return !!drawn;
}

async function load() {
  state = await api("/api/state");
  // The vault is its own route because it knows about entries the form does
  // not — a key minted before anything names it.
  state.vault = (await api("/api/vault")).entries || [];
  state.library = (await api("/api/library")).entries || [];
  await loadMore();
  document.getElementById("settings-root").textContent = state.root;
  render();
}

window.addEventListener("ns:route", (e) => {
  setRoute(e.detail);
  // A new place opens at its top; a redraw after a save (load) stays where it was.
  if (state && render()) window.scrollTo(0, 0);
  if (route && route.place === "bots") readOverview();
});
window.addEventListener("ns:live", () => { if (state) liveCells(); });

load().then(readOverview, (e) => {
  main.replaceChildren(el("section", {},
    el("h2", {}, "Cannot read the settings"),
    el("p", { class: "msg bad" }, e.message),
    el("p", { class: "help" },
      "If this says 401, the link's token is not the page's: run ns-app admin-link and open " +
      "the link it prints.")));
});
})();
