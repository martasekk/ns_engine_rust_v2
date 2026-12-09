// The settings tabs of the shell (index.html): Bot, Connectors, Keys and Advanced, drawn from the
// schema's sections (admin/schema.rs), each with its tab and its owner. In a scope of its own, because flows.js shares the page and has a TOKEN, an api and an el of its own.
(() => {
// The token came in the link's fragment, which is never sent with a request; the shell has moved
// it into sessionStorage and out of the address bar.
const TOKEN = sessionStorage.getItem("ns_admin_token") || "";

const main = document.getElementById("settings-main");
let state = null;
// The bot the Bot tab's bot sections edit: the shell's ?bot=, the same the Flows tab reads. A
// row's click switches it with a reload, through the shell, as its picker does.
const chosenBot = new URLSearchParams(location.search).get("bot");
// The shell's tab: flows, bot, connectors, keys or advanced. It says when it changes.
let tab = document.body.dataset.tab || "flows";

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
// to, and that form's next drawing shows it once.
const savedLines = {};

function savedLine(key) {
  const text = savedLines[key];
  delete savedLines[key];
  return el("span", { class: text ? "msg ok" : "msg" }, text || null);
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
  const names = (state.vault || []).map((s) => s.name);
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
        el("span", {}, "its own list (off: config.toml's, under Advanced)")));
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

// The sections the schema draws on this tab: always, and those for a config with bots or with
// none (S5p).
function sectionsOn(name) {
  const which = (state.bots || []).length ? "bots" : "nobots";
  return (state.sections || []).filter((s) => s.tab === name &&
    (s.shown === "always" || s.shown === which));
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

// What a running `ns-app serve` reads again by itself when config.toml changes (WhatsApp plan W4,
// Telegram plan T4): the WhatsApp account, the verification variable and a bot's numbers; the
// Telegram tokens, the public address and the Bot API. Everything else waits for a restart. The
// same paths name the platform keys in the vault's references, a bot's token as
// `bots.<id>.telegram_token_env`.
const LIVE = new Set(["whatsapp.phone_number_id", "whatsapp.access_token_env",
  "whatsapp.app_secret_env", "http.whatsapp_verify_token_env", "whatsapp_numbers",
  "telegram_token_env", "telegram.token_env", "telegram.api_base", "http.public_url"]);

function isLive(path) {
  return LIVE.has(path) || /^bots\.[^.]+\.telegram_token_env$/.test(path);
}
const PICKED_UP = "a running ns-app serve picks this up at once";

// A value as the form draws it, so a saved value and a collected one compare: a list as its
// lines, an unset flag as its default.
function asDrawn(field, value) {
  if (field.kind === "flag") {
    return String(value === true || ((value === null || value === undefined) && field.default === "on"));
  }
  if (Array.isArray(value)) return value.join("\n");
  return value === null || value === undefined ? "" : String(value).trim();
}

// What a save says about when it takes effect, from the fields it changed.
function takesEffect(section, values) {
  const saved = valuesFor(section);
  const changed = section.fields
    .filter((f) => f.path in values && asDrawn(f, values[f.path]) !== asDrawn(f, saved[f.path]))
    .map((f) => f.path);
  const live = changed.filter(isLive);
  if (live.length && live.length === changed.length) return PICKED_UP + ".";
  if (live.length) {
    return "a running ns-app serve picks up the WhatsApp or Telegram change at once; restart " +
      "ns-app for the rest.";
  }
  return "restart ns-app for it to take effect.";
}

// True for a variable config.toml names as a WhatsApp key or a Telegram token.
function isPlatformKey(name) {
  const known = vaultEntry(name);
  return !!known && (known.referenced_by || []).some((r) => isLive(r.path));
}

// What a saved key says: a platform key is read again by a running serve, unless it was exported
// before serve started (serve names those when it starts).
function keySaved(name) {
  return isPlatformKey(name)
    ? "Saved to the vault — " + PICKED_UP + ", unless it was exported before serve started."
    : "Saved to the vault.";
}

async function saveValues(section, values, key) {
  const when = takesEffect(section, values);
  const out = isBotSection(section)
    ? await api("/api/settings", { bot: chosenBot, values })
    : await api("/api/settings", { values });
  await reloadSaying(key, "Saved to " + out.saved + " — " + when);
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
    ...section.fields.filter(fieldShown).map((f) => control(f, values[f.path])));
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
  const rows = bots.map((b) => el("tr", { class: b.id === chosenBot ? "chosen" : null,
      onclick: () => { if (b.id !== chosenBot) window.nsShell.switchBot(b.id); } },
    el("td", {}, el("div", {}, b.name || b.id),
      b.name ? el("div", { class: "help mono" }, b.id) : null,
      b.problem ? el("div", { class: "msg bad" }, b.problem) : null,
      b.flow_warning ? el("div", { class: "help sharing" }, b.flow_warning) : null),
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
          b.id + " again picks them up. Restart ns-app serve afterwards.");
        if (!ok) return;
        try {
          const out = await api("/api/bot/remove", { id: b.id });
          savedLines["bots"] = "Removed " + b.id + "; left on disk: " + out.left_on_disk.join("; ") +
            ((out.settings_gone || []).length ? ". Gone with its entry: " + out.settings_gone.join(", ") : "");
          if (b.id === chosenBot) window.nsShell.switchBot(""); else await load();
        } catch (err) { fail(err); }
      } }, "Remove")))));
  const newId = el("input", { type: "text", placeholder: bots.length ? "new bot id, e.g. returns" : "local" });
  const msg = savedLine("bots");
  return el("section", {},
    el("h2", {}, "Bots"),
    el("p", { class: "note" },
      "The bots config.toml runs, one [[bots]] entry each. Click a row to edit that bot below " +
      "and its flows on the Flows tab."),
    state.botsWarning ? el("p", { class: "help sharing" }, state.botsWarning) : null,
    rows.length
      ? el("table", { class: "pick" }, el("thead", {}, el("tr", {},
          el("th", {}, "Bot"), el("th", {}, "Model"), el("th", {}, "Reached by"), el("th", {}, ""))),
          el("tbody", {}, ...rows))
      : el("p", { class: "help" }, "None listed: config.toml runs one bot, local."),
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
          window.nsShell.switchBot(id);
        } catch (e) { fail(e); }
      } }, "Add a bot")),
    msg, said,
    el("p", { class: "help" }, "An id is letters, digits, - and _, and never changes; " +
      "Rename changes the name this page shows."));
}

function botTab() {
  const hasBots = (state.bots || []).length > 0;
  const forBot = (s) => !isBotSection(s) || !!botRow(chosenBot);
  return el("div", {},
    el("div", { class: "banner" },
      hasBots
        ? "config.toml's settings, and below the bot chosen above. Every bot takes config.toml's " +
          "unless its [[bots]] entry says otherwise."
        : "config.toml's settings: it runs one bot, local."),
    botsSection(),
    hasBots && !botRow(chosenBot)
      ? el("p", { class: "help" }, "Choose a bot above to edit its own settings.")
      : null,
    ...sectionsOn("bot").filter(forBot).map((s) =>
      s.fields.some((f) => f.path === "library.persona") ? personaSection(s) : sectionForm(s)),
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
      await api("/api/secret", { name, value: input.value });
      input.value = "";
      await reloadSaying(key, keySaved(name));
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
  const sections = sectionsOn("connectors");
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
        " Under jwt each client signs a token with the keys under Advanced, not a shared token."),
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
      "the card or on the Keys tab, never shown."),
    ...cards,
    // Anything the schema adds to this tab that no card draws yet, as a plain section.
    ...sections.filter((s) => !used.has(s)).map((s) => sectionForm(s)));
}


function advancedTab() {
  const drawn = sectionsOn("advanced").filter((s) => {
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
        await api("/api/secret", { name: s.name, value: input.value });
        input.value = "";
        await reloadSaying(key, keySaved(s.name));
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
      await api("/api/library", { kind: entry.kind, name: entry.name, text: area.value });
      await reloadSaying(key, "Saved — restart ns-app for it to take effect.");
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

function render() {
  if (tab === "flows") return;
  main.replaceChildren(
    tab === "bot" ? botTab()
      : tab === "connectors" ? connectorsTab()
      : tab === "advanced" ? advancedTab()
      : keysTab());
}

async function load() {
  state = await api("/api/state");
  // The vault is its own route because it knows about entries the form does
  // not — a key minted before anything names it.
  state.vault = (await api("/api/vault")).entries || [];
  state.library = (await api("/api/library")).entries || [];
  document.getElementById("settings-root").textContent = state.root;
  render();
}

window.addEventListener("ns:tab", (e) => {
  tab = e.detail;
  if (state) render();
});

load().catch((e) => {
  main.replaceChildren(el("section", {},
    el("h2", {}, "Cannot read the settings"),
    el("p", { class: "msg bad" }, e.message),
    el("p", { class: "help" },
      "If this says 401, open the link ns-app printed — it carries the token for this run.")));
});
})();
