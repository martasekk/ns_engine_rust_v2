'use strict';
let flow = null;
let latest = null;
let selectedId = null;
let layout = {};
let sel = null;
// The endless canvas: world coords are unbounded; the view maps them to the
// screen. screen = world * z + (x, y).
let view = { x: 0, y: 0, z: 1 };
let pendingConnect = null;   // action name a "connect from here" started at

// ---- undo / clipboard ----
// The undo unit is the whole flow document: dirty() snapshots the state a
// mutation replaced, so every edit path gets undo for free. Layout and view
// are cosmetic and deliberately not part of history.
let undoStack = [];
let redoStack = [];
let docBaseline = null;      // JSON string of `flow` as of the last commit
let clipboardObj = null;     // {kind, data} — internal clipboard
let lastMouse = { x: 200, y: 200 };  // last cursor position, world coords (paste target)

const $ = id => document.getElementById(id);
// The page's link carries its token in the fragment, which is never sent with a request (ns-app
// admin-link prints it). The shell (index.html) has already moved it into sessionStorage and out of
// the address bar.
const TOKEN = sessionStorage.getItem('ns_admin_token') || '';
const token = () => TOKEN;
// The bot whose flows these are (bots/<id>/flows/), or null for the shared library. Read once at
// load: the shell goes to another bot's flows with a full reload of /?bot=<id>#/bots/<id>/flows.
const BOT = new URLSearchParams(location.search).get('bot');
// Page plan 3h: the shared flow the bot runs as its default, open read-only in the bot's editor
// ({ id, usedBy }), or null while the open flow is the editor's own.
let readOnly = null;
// The shell's pure helpers (view.mjs), handed on as window.nsShell.view.
const shellView = () => (window.nsShell && window.nsShell.view) || {};
const sharedOf = body => BOT && shellView().sharedDefault ? shellView().sharedDefault(body, BOT) : null;
const usedBy = bots => shellView().usedByText ? shellView().usedByText(bots) : 'used by ' + bots.join(', ');
// Said instead of an edit while a shared flow is open in a bot: true when it is.
function refuseReadOnly() {
  if (!readOnly) return false;
  report({ errors: [], warnings: [readOnly.id + ' is a shared flow: read-only here. '
    + 'Copy into this bot to change it for ' + BOT + ', or Edit in Shared to change it for every bot that runs it.'] });
  return true;
}
// The editor is one tab of the shell; its window-level keys and clicks act only while that tab shows.
function flowsShown() { return document.body.classList.contains('tab-flows'); }
// The shell calls this when the Flows tab is shown: lanes and the bot map measure their boxes,
// which measure as nothing while the tab is hidden.
function flowsTabShown() { if (BOT || flow) drawGraph(); }

// `shared`: the shared library's, even in a bot's editor (its read-only shared flow).
async function api(path, opts = {}, shared = false) {
  if (BOT && !shared) path += (path.includes('?') ? '&' : '?') + 'bot=' + encodeURIComponent(BOT);
  opts.headers = Object.assign(
    { 'authorization': 'Bearer ' + token(), 'content-type': 'application/json' },
    opts.headers || {});
  let res;
  try { res = await fetch(path, opts); }
  catch (e) { return { status: 0, body: { error: 'the page\'s server did not answer — is ns-app still running?' } }; }
  // Returned like any other refusal, not thrown: nothing catches it, and the caller says it where it belongs.
  if (res.status === 401) return { status: 401, body: { error: 'Not authorised: run ns-app admin-link and open the link it prints.' } };
  return { status: res.status, body: await res.json().catch(() => null) };
}

// What a save did, from its answer's "applied" field, worded by the shell (one-process plan C4):
// { text, tone } with tone 'ok', 'warn' or 'bad'; null for an answer without the field.
async function appliedSaid(body) {
  try { return window.nsShell && window.nsShell.afterSave ? await window.nsShell.afterSave(body) : null; }
  catch (e) { return null; }
}

// A save's report: `okMsg`, then what the save did. Applied, it is part of the ok line; not
// applied, or only in part, it is a warning, which stays until the next report.
function reportSaved(said, okMsg, warnings) {
  const w = (warnings || []).slice();
  if (said && said.tone !== 'ok') w.push(said.text);
  report({ errors: [], warnings: w }, okMsg + (said && said.tone === 'ok' ? ' — ' + said.text : ''));
}

// The server's rule for a name in flows/ (bots.rs, valid_library_name). Said by the page before a
// request is made: in the address a name is percent-encoded, and the server's refusal shows it that
// way ("bad%20id").
const usableName = id => /^[A-Za-z0-9_-]{1,64}$/.test(id);
const badName = id => ({ errors: [`"${id}" is not a usable flow name: letters, digits, - and _ only`], warnings: [] });

// ---- what v2 does not run ----
// v2 keeps every field of a v1 flow file and checks it, but acts on part of it: an action's
// component and guard decide which tools the model is offered, and the required roles decide what
// it is told to collect (docs/flows-spec.md). The rest is marked where it is edited, so a save's
// warnings are not the first place it is said.
const NOT_RUN = {
  action: 'everything below is checked, but the model fills the tool\'s arguments',
  template: 'v2 does not render templates: the model writes every reply',
  fastpath: 'v2 does not run fast-path rules: they answer nothing',
  reply: 'the model writes every reply, whatever is chosen here',
  followup: 'v2 does not wake conversations',
};
const notRunNote = why => 'Stored, not run by v2 yet — ' + why + '.';

// A refusal comes in two shapes: {errors, warnings} from the flow check, and {error} for everything
// else (a name the server will not use, a file it could not write). Both have to reach the page.
function failure(status, body, what) {
  const errors = body && Array.isArray(body.errors) && body.errors.length ? body.errors
    : [body && body.error ? body.error : `${what} failed (${status})`];
  return { errors, warnings: (body && body.warnings) || [] };
}

// ---- unsaved edits ----
// The flow as it was loaded, saved or created. The version is left out: Save sets it.
let savedDoc = null;
const docKey = f => JSON.stringify(Object.assign({}, f, { version: 0 }));
function unsaved() { return flow !== null && savedDoc !== null && docKey(flow) !== savedDoc; }
function okToDiscard() {
  return !unsaved() || confirm(`${flow.id} has edits that are not saved. Drop them?`);
}
// Set once the user has agreed to drop the edits (the shell's bot switch asks first), so the
// reload that follows does not ask a second time.
let leaving = false;
function flowsMayLeave() {
  if (!okToDiscard()) return false;
  leaving = true;
  return true;
}
// Leaving the page (reload, closing the tab), from any tab: the browser asks in its own words.
window.addEventListener('beforeunload', (e) => {
  if (unsaved() && !leaving) { e.preventDefault(); e.returnValue = ''; }
});

// ================= flows =================
async function boot() {
  const { status, body } = await api('/api/flows?off=1');
  if (status !== 200) { $('flowlist').textContent = failure(status, body, 'loading the flows').errors[0]; return; }
  const list = $('flowlist'); list.innerHTML = '';
  const row = (id, detail) => {
    const div = document.createElement('div');
    div.className = 'flow' + (id === selectedId ? ' active' : '');
    div.textContent = id + ' ';
    const small = document.createElement('small');
    small.textContent = detail;
    div.appendChild(small);
    list.appendChild(div);
    return div;
  };
  // S5o: the default flow is marked; a bot's other flows offer "make default".
  for (const f of body.flows) {
    const off = (body.off || []).includes(f.id);
    const isDefault = f.id === body.default;
    const div = row(f.id, 'v' + f.latest_version + (off ? ' · off' : '') + (isDefault ? ' · default' : ''));
    // Shared's list names the bots that run each flow (page plan 3h).
    if (!BOT && body.used_by && body.used_by[f.id]) {
      div.lastChild.textContent += ' · ' + usedBy(body.used_by[f.id]);
    }
    div.onclick = () => { if (okToDiscard()) open(f.id); };
    if (BOT && !isDefault && !off) {
      const make = document.createElement('button');
      make.className = 'quiet';
      make.textContent = 'make default';
      make.title = 'the flow ' + BOT + ' runs on every turn (its flow key in config.toml)';
      make.onclick = (e) => { e.stopPropagation(); makeDefault(f.id); };
      div.appendChild(make);
    }
  }
  if (BOT && body.warning) {
    const warn = document.createElement('div');
    warn.className = 'muted';
    warn.style.cssText = 'margin-top:6px; color: var(--err)';
    warn.textContent = body.warning;
    list.appendChild(warn);
  }
  // Page plan 3h: the bot's default is a shared flow: listed, marked, and opened read-only.
  const shared = sharedOf(body);
  if (shared) {
    const div = row(shared.id, 'default · shared, ' + usedBy(shared.usedBy));
    div.className = 'flow' + (readOnly && readOnly.id === shared.id ? ' active' : '');
    div.title = 'flows/' + shared.id + ' in the shared library: read-only here; Copy into this bot to change it for ' + BOT;
    div.onclick = () => { if (okToDiscard()) open(shared.id, null, shared); };
  }
  // A new flow is not on disk until its first save, so the server's list cannot show it as the open one.
  if (flow && latest === null && !body.flows.some(f => f.id === selectedId)) row(selectedId, 'not saved');
  if (!list.children.length) {
    list.innerHTML = '<span class="muted">none yet</span>';
    if (BOT) {
      const hint = document.createElement('div');
      hint.className = 'muted';
      hint.style.marginTop = '6px';
      hint.textContent = 'Start with "+ flow". "load sample flows" in the test chat adds four flows; ' +
        'ns-app runs only the one ' + BOT + ' names as its flow, and the others are for the test chat.';
      list.appendChild(hint);
    }
  }
  if (BOT) {
    restFlowPicker(body.flows.map(f => f.id));
    await loadBotFlows(body);
    // The test chat sends the open flow with every turn, so the map opens one when none is.
    const first = body.flows.find(f => !(body.off || []).includes(f.id)) || body.flows[0];
    if (!flow && first) { drawGraph(); open(first.id); return; }
    if (!flow && shared) { drawGraph(); open(shared.id, null, shared); return; }
    drawGraph();
  }
}

// The bot's rest flow (its `rest_flow`, else [library] rest_flow): where the test chat sits when no
// other flow is on. Production ignores it until flow switching (flow-switching plan, D4), so it says
// "test chat only". Read from /api/try/setup; saved through /api/settings as the bot's own key.
async function restFlowPicker(ids) {
  const list = $('flowlist');
  const wrap = document.createElement('label');
  wrap.className = 'muted';
  wrap.style.cssText = 'display:block; margin-top:10px; font-size:12px';
  wrap.title = 'where the conversation sits when no other flow is on, and where an edge to "rest" leads';
  wrap.append('rest flow (test chat only) ');
  const pick = document.createElement('select');
  pick.style.cssText = 'margin-top:4px; width:100%';
  const said = document.createElement('div');
  // Appended now, filled after the read: a boot() that runs again meanwhile resets the list and
  // takes this one with it, rather than finding a second picker appended late.
  wrap.append(pick, said);
  list.appendChild(wrap);
  const headers = { 'authorization': 'Bearer ' + token(), 'content-type': 'application/json' };
  let current = null;
  try {
    const { status, body } = await api('/api/try/setup', { method: 'POST', body: '{}' });
    if (status === 200) current = body.rest ?? null;
  } catch (e) { /* drawn without the current value; a save still says what happened */ }
  const options = [['', 'the general bot']].concat(ids.map(id => [id, id]));
  if (current && !ids.includes(current)) options.push([current, current + ' (not one of these)']);
  for (const [value, text] of options) pick.append(new Option(text, value));
  pick.value = current || '';
  pick.onchange = async () => {
    said.textContent = 'saving…';
    const res = await fetch('/api/settings', { method: 'POST', headers,
      body: JSON.stringify({ bot: BOT, values: { rest_flow: pick.value } }) });
    const out = await res.json().catch(() => ({}));
    const words = res.ok ? await appliedSaid(out) : null;
    said.style.color = !res.ok || (words && words.tone === 'bad') ? 'var(--err)'
      : words && words.tone === 'warn' ? 'var(--warn)' : '';
    said.textContent = res.ok ? (words ? words.text : 'saved') : (out.error || 'not saved (' + res.status + ')');
  };
}

// S5o: makes `id` the bot's default flow, the one ns-app runs: its flow key in config.toml.
async function makeDefault(id) {
  const res = await fetch('/api/settings', { method: 'POST',
    headers: { 'authorization': 'Bearer ' + token(), 'content-type': 'application/json' },
    body: JSON.stringify({ bot: BOT, values: { flow: id } }) });
  const out = await res.json().catch(() => ({}));
  if (res.ok) reportSaved(await appliedSaid(out), id + ' is now ' + BOT + '\'s default flow');
  else report({ errors: [out.error || ('not saved (' + res.status + ')')], warnings: [] });
  boot();
}

// Loads without asking: callers that act on a click check okToDiscard() first. `shared`: the
// bot's shared default ({ id, usedBy }, page plan 3h), read from the library and opened read-only.
async function open(id, version, shared) {
  const q = version ? `?version=${version}` : '';
  const { status, body } = await api(`/api/flows/${id}${q}`, {}, !!shared);
  if (status !== 200) { report(failure(status, body, `loading ${id}`)); return; }
  const vs = await api(`/api/flows/${id}/versions`, {}, !!shared);
  if (vs.status !== 200) { report(failure(vs.status, vs.body, `loading the versions of ${id}`)); return; }
  const switching = id !== selectedId;
  readOnly = shared ? { id, usedBy: shared.usedBy } : null;
  selectedId = id;
  sel = null;
  pendingConnect = null;
  flow = body;
  savedDoc = docKey(flow);
  undoStack = []; redoStack = [];
  docBaseline = JSON.stringify(flow);
  latest = Math.max(...vs.body.versions);
  loadLayout();
  renderHistory(vs.body.versions, body.version);
  renderAll();
  if (switching) fitView();
  boot();
}

function newFlow() {
  if (!okToDiscard()) return;
  const id = (prompt('flow id (letters, digits, - and _):') || '').trim();
  if (!id) return;
  if (!usableName(id)) { report(badName(id)); return; }
  readOnly = null;
  selectedId = id;
  sel = null;
  latest = null;
  flow = { id, version: 1, roles: {}, required_roles: [], actions: [],
           fast_path: [], reply_template: null, templates: {}, follow_up_ms: null };
  savedDoc = docKey(flow);
  undoStack = []; redoStack = [];
  docBaseline = JSON.stringify(flow);
  loadLayout();
  renderHistory([], 1);
  renderAll();
  fitView();
  boot();   // the list still marks the flow that was open before
}

function renderHistory(versions, current) {
  $('history').innerHTML = '';
  for (const v of versions) {
    const s = document.createElement('span');
    s.className = 'v' + (v === current ? ' current' : '');
    s.textContent = 'v' + v;
    s.title = 'load this version';
    s.onclick = () => { if (okToDiscard()) open(selectedId, v, readOnly); };
    // A shared flow's versions are Shared's to delete.
    if (versions.length > 1 && !readOnly) {
      const x = document.createElement('b');
      x.className = 'x'; x.textContent = '✕';
      x.title = 'delete this version';
      x.onclick = async (ev) => {
        ev.stopPropagation();
        // Deleting reloads the flow, so edits that are not saved go with it: say so in the one question.
        if (!confirm(`Delete ${selectedId} v${v}? Deleting the latest rolls back to the previous version.`
            + (unsaved() ? ' Your edits that are not saved will be dropped too.' : ''))) return;
        const { status, body } = await api(
          `/api/flows/${selectedId}/versions/${v}`, { method: 'DELETE' });
        if (status !== 200) { report(failure(status, body, `deleting v${v}`)); return; }
        reportSaved(await appliedSaid(body), `deleted v${v}; latest is now v${body.latest_version}`);
        open(selectedId);
      };
      s.appendChild(x);
    }
    $('history').appendChild(s);
  }
}

function renderAll() {
  $('topbar').hidden = false;
  // Page plan 3h: a shared flow open in a bot has no Save; it is copied, or edited in Shared.
  $('savebtn').hidden = !!readOnly;
  $('sharedbar').hidden = !readOnly;
  $('sharedsaid').textContent = readOnly ? 'shared, ' + usedBy(readOnly.usedBy) + ' · read-only here' : '';
  $('objedit').readOnly = !!readOnly;
  $('zoomhud').hidden = false;
  $('title').textContent = flow.id;
  $('latest').textContent = latest === null ? '—' : latest;
  $('nextv').textContent = latest === null ? flow.version : latest + 1;
  renderTree();
  drawGraph();
  renderInspector();
  scheduleTryState();
}

// ================= object tree (left) =================
function treeGroup(label, addFn, notRun) {
  const g = document.createElement('div');
  g.className = 't-group';
  g.textContent = label;
  if (notRun) {
    const s = document.createElement('span');
    s.className = 'notrun'; s.textContent = 'not run by v2';
    s.title = notRunNote(notRun);
    g.appendChild(s);
  }
  if (addFn) {
    const b = document.createElement('b');
    b.textContent = '+'; b.title = 'add';
    b.onclick = addFn;
    g.appendChild(b);
  }
  return g;
}

function treeItem(label, detail, s, delFn) {
  const d = document.createElement('div');
  d.className = 't-item' + (sameSel(s) ? ' sel' : '');
  // Names and template text come from the flow file: put on the page as text, never as markup.
  d.textContent = label;
  if (detail) {
    const small = document.createElement('small');
    small.textContent = detail;
    d.append(' ', small);
  }
  d.onclick = () => select(s);
  if (delFn) {
    const x = document.createElement('b');
    x.className = 'x'; x.textContent = '✕';
    x.onclick = (ev) => { ev.stopPropagation(); delFn(); };
    d.appendChild(x);
  }
  return d;
}

function sameSel(s) {
  return sel && JSON.stringify(s) === JSON.stringify(sel);
}

function addTemplatePrompt() {
  const k = prompt('template id:');
  if (!k) return;
  flow.templates[k] = '';
  dirty(); select({ kind: 'template', key: k });
}

function addFastPathRule() {
  flow.fast_path.push({ match_on: null, pattern: '', sets: {}, reply_template: '' });
  dirty(); select({ kind: 'fastpath', index: flow.fast_path.length - 1 });
}

function renderTree() {
  const t = $('tree'); t.innerHTML = '';

  t.appendChild(treeGroup('flow'));
  t.appendChild(treeItem('whole document', `v${flow.version}`, { kind: 'root' }));
  t.appendChild(treeItem('about',
    (flow.disabled ? 'off · ' : '') + (flow.description ? flow.description.slice(0, 24) : 'no description'),
    { kind: 'about' }));

  t.appendChild(treeGroup('actions', () => addAction()));
  for (const a of flow.actions)
    t.appendChild(treeItem(a.name, a.component, { kind: 'action', name: a.name },
      () => removeAction(a.name)));

  t.appendChild(treeGroup('templates', addTemplatePrompt, NOT_RUN.template));
  for (const k of Object.keys(flow.templates))
    t.appendChild(treeItem(k, flow.templates[k].slice(0, 24), { kind: 'template', key: k },
      () => { delete flow.templates[k]; if (flow.reply_template === k) flow.reply_template = null; dirty(); }));

  t.appendChild(treeGroup('fast path', addFastPathRule, NOT_RUN.fastpath));
  flow.fast_path.forEach((r, i) =>
    t.appendChild(treeItem(`rule ${i}`, `${r.pattern ?? ''} → ${r.reply_template}`,
      { kind: 'fastpath', index: i },
      () => { flow.fast_path.splice(i, 1); dirty(); })));

  t.appendChild(treeGroup('memory'));
  t.appendChild(treeItem('roles → slots', Object.keys(flow.roles).length + ' role(s)',
    { kind: 'roles' }));
  t.appendChild(treeItem('required roles', flow.required_roles.join(', ') || 'none',
    { kind: 'required' }));

  t.appendChild(treeGroup('reply', null,
    'the model writes every reply, and v2 does not wake conversations'));
  const rt = flow.reply_template;
  t.appendChild(treeItem('reply',
    rt == null ? '(model-generated)' : rt === '' ? '(silent)'
      : rt.startsWith('$out:') ? 'from ' + rt : 'template: ' + rt,
    { kind: 'reply' }));
  t.appendChild(treeItem('follow-up timer',
    flow.follow_up_ms == null ? 'off' : flow.follow_up_ms + ' ms', { kind: 'followup' }));
}

function refresh() {
  if (sel && !resolveSel(sel)) sel = null;
  renderTree(); drawGraph(); renderInspector();
  scheduleTryState();   // an edit can change what the open test chat's flow offers
}

function dirty() {
  // Every edit ends here: on a read-only shared flow it is put back and refused (page plan 3h).
  if (readOnly && docBaseline !== null) {
    flow = JSON.parse(docBaseline);
    refresh();
    refuseReadOnly();
    return;
  }
  const now = JSON.stringify(flow);
  if (docBaseline !== null && now !== docBaseline) {
    undoStack.push(docBaseline);
    if (undoStack.length > 100) undoStack.shift();
    redoStack = [];
  }
  docBaseline = now;
  refresh();
}

function undo() {
  if (!undoStack.length) { report({ errors: [], warnings: [] }, 'nothing to undo'); return; }
  redoStack.push(JSON.stringify(flow));
  const snap = undoStack.pop();
  flow = JSON.parse(snap);
  docBaseline = snap;
  refresh();
  report({ errors: [], warnings: [] }, `undo — ${undoStack.length} left`);
}

function redo() {
  if (!redoStack.length) { report({ errors: [], warnings: [] }, 'nothing to redo'); return; }
  undoStack.push(JSON.stringify(flow));
  const snap = redoStack.pop();
  flow = JSON.parse(snap);
  docBaseline = snap;
  refresh();
  report({ errors: [], warnings: [] }, 'redo');
}

// ================= inspector (right) =================
function resolveSel(s) {
  switch (s.kind) {
    case 'about': return [{ description: flow.description || '', disabled: !!flow.disabled }, false,
      'description: what this flow handles, in a sentence; the general bot is told it, and the classifier picks the flow by it · disabled: kept but not run', false];
    case 'root': return [flow, false,
      'the entire flow document — id and version included', false];
    case 'action': {
      const a = flow.actions.find(x => x.name === s.name);
      return a ? [a, false,
        'component: the name of a tool the bot has (its own, a module\'s or a built-in one); the model is offered it only while the guard holds · reads: role names or $out:action.field · writes: roles', true] : null;
    }
    case 'template': return s.key in flow.templates ? [flow.templates[s.key], true,
      '{slot_name} placeholders are filled from memory; a missing one renders empty', true] : null;
    case 'fastpath': return flow.fast_path[s.index] !== undefined
      ? [flow.fast_path[s.index], false,
        'match_on: null matches the message text, or name a field · sets: role → value', true] : null;
    case 'roles': return [flow.roles, false,
      'role (a detail the flow collects) → slot (the fact key it is remembered under); a role is filled once that fact exists', false];
    case 'required': return [flow.required_roles, false,
      'while one of these is not filled, the model is told to collect it', false];
    case 'reply': return [flow.reply_template, false,
      'a template id, or null to generate the reply with the model', false];
    case 'followup': return [flow.follow_up_ms, false,
      'milliseconds of silence before a follow-up · null = off', false];
  }
  return null;
}

function select(s) {
  sel = s;
  // The inspector and the test chat share the right side: picking something to inspect closes the chat
  // panel. The chat itself is kept, and "Test chat" brings it back.
  if (s && chatOpen) toggleChat();
  renderTree();
  renderInspector();
  if (flow && mapMode === 'lanes') drawLanes();
  document.querySelectorAll('.node').forEach(n =>
    n.classList.toggle('sel', s && s.kind === 'action' && n.dataset.name === s.name));
}

function selTitle(s) {
  switch (s.kind) {
    case 'root': return ['whole document', 'flow'];
    case 'about': return ['about this flow', 'description, disabled'];
    case 'action': return ['action: ' + s.name, `actions[${s.name}]`];
    case 'template': return ['template: ' + s.key, `templates.${s.key}`];
    case 'fastpath': return ['fast-path rule ' + s.index, `fast_path[${s.index}]`];
    case 'roles': return ['roles → slots', 'roles'];
    case 'required': return ['required roles', 'required_roles'];
    case 'reply': return ['default reply template', 'reply_template'];
    case 'followup': return ['follow-up timer', 'follow_up_ms'];
  }
}

// 'ui' builds buttons and fields that commit immediately (undo covers every
// step); 'json' is the raw view with an explicit Apply. The whole-document
// selection is JSON-only; templates are always plain text.
let inspectorMode = 'ui';
function setMode(m) { inspectorMode = m; renderInspector(); }

function renderInspector() {
  const r = $('right');
  if (!sel || chatOpen) { r.hidden = true; return; }
  const resolved = resolveSel(sel);
  if (!resolved) { r.hidden = true; return; }
  const [value, isText, hint, deletable] = resolved;
  r.hidden = false;
  const [title, path] = selTitle(sel);
  $('objtitle').textContent = title;
  $('objpath').textContent = path;
  $('objhint').textContent = hint;
  $('objdel').hidden = !deletable;
  // An action is run in part, so its mark sits inside the form, above the part that is not.
  const why = sel.kind === 'action' ? null : NOT_RUN[sel.kind];
  $('objnote').hidden = !why;
  $('objnote').textContent = why ? notRunNote(why) : '';

  const jsonOnly = sel.kind === 'root';
  const uiMode = !jsonOnly && !isText && inspectorMode === 'ui';
  $('mode-ui').classList.toggle('on', uiMode || isText);
  $('mode-json').classList.toggle('on', !uiMode && !isText);

  const ta = $('objedit');
  if (uiMode) {
    ta.hidden = true; $('jsonbtns').hidden = true;
    const form = $('objform');
    form.hidden = false;
    form.innerHTML = '';
    buildForm(form);
    // Delete stays reachable from UI mode too.
    if (deletable) {
      const del = document.createElement('button');
      del.className = 'row-del'; del.textContent = 'delete';
      del.style.border = '1px solid var(--line)';
      del.onclick = deleteObj;
      form.appendChild(del);
    }
  } else {
    $('objform').hidden = true;
    ta.hidden = false; $('jsonbtns').hidden = false;
    ta.classList.toggle('text', isText);
    ta.value = isText ? value : JSON.stringify(value, null, 2);
  }
}

// ---- friendly form builders (commit immediately via dirty()) ----
function el(tag, attrs, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (k === 'onchange' || k === 'onclick' || k === 'oninput') e[k] = v;
    else if (k === 'checked' || k === 'selected' || k === 'value') e[k] = v;
    else e.setAttribute(k, v);
  }
  for (const k of kids) e.appendChild(typeof k === 'string' ? document.createTextNode(k) : k);
  return e;
}
function frow(label, ...kids) {
  return el('div', { class: 'f-row' }, el('label', {}, label), ...kids);
}

function buildForm(form) {
  switch (sel.kind) {
    case 'action': buildActionForm(form); break;
    case 'fastpath': buildFastPathForm(form); break;
    case 'roles': buildRolesForm(form); break;
    case 'required': buildRequiredForm(form); break;
    case 'reply': buildReplyForm(form); break;
    case 'followup': buildFollowupForm(form); break;
    case 'about': buildAboutForm(form); break;
  }
}

function renameAction(oldName, newName) {
  if (!newName || newName === oldName) return;
  if (flow.actions.some(a => a.name === newName)) { alert('name already used'); return; }
  for (const a of flow.actions) {
    a.reads = (a.reads || []).map(r =>
      r.replace(new RegExp(`^\\$out:${oldName.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\.`), `$out:${newName}.`));
  }
  flow.actions.find(a => a.name === oldName).name = newName;
  layout[newName] = layout[oldName]; delete layout[oldName]; saveLayout();
  sel = { kind: 'action', name: newName };
  dirty();
}

function buildActionForm(form) {
  const act = flow.actions.find(a => a.name === sel.name);
  if (!act) return;
  const roles = Object.keys(flow.roles);

  form.appendChild(frow('name', el('input', { type: 'text', value: act.name,
    onchange: e => renameAction(act.name, e.target.value.trim()) })));

  form.appendChild(frow('component (tool name)', el('input', { type: 'text', value: act.component,
    placeholder: 'a tool the bot has',
    onchange: e => { act.component = e.target.value.trim(); dirty(); } })));

  // ---- guard ----
  const kinds = ['always', 'never', 'roles_filled', 'role_missing', 'intent_is'];
  const gsel = el('select', { onchange: e => {
    const k = e.target.value;
    act.when = k === 'roles_filled' ? { when: k, value: [] }
      : k === 'role_missing' ? { when: k, value: roles[0] || '' }
      : k === 'intent_is' ? { when: k, value: '' }
      : { when: k };
    dirty();
  } }, ...kinds.map(k => el('option', { value: k, selected: (act.when?.when === k) },
      k === 'intent_is' ? 'intent_is (never holds in v2)' : k)));
  const gval = el('div', { style: 'margin-top:4px' });
  const w = act.when || { when: 'always' };
  if (w.when === 'roles_filled') {
    for (const r of roles) {
      gval.appendChild(el('div', { class: 'check' },
        el('input', { type: 'checkbox', checked: (w.value || []).includes(r),
          onchange: e => {
            w.value = w.value || [];
            if (e.target.checked) w.value.push(r);
            else w.value = w.value.filter(x => x !== r);
            act.when = w; dirty();
          } }),
        r));
    }
    if (!roles.length) gval.appendChild(el('span', { class: 'muted' }, 'no roles declared yet'));
  } else if (w.when === 'role_missing') {
    gval.appendChild(el('select', { onchange: e => { w.value = e.target.value; act.when = w; dirty(); } },
      ...roles.map(r => el('option', { value: r, selected: w.value === r }, r))));
  } else if (w.when === 'intent_is') {
    gval.appendChild(el('input', { type: 'text', value: w.value || '', placeholder: 'intent name',
      onchange: e => { w.value = e.target.value.trim(); act.when = w; dirty(); } }));
  }
  form.appendChild(frow('when (guard)', gsel, gval));

  form.appendChild(frow('then (edges, first that holds wins)', edgesEditor(act)));

  form.appendChild(el('div', { class: 'f-note notrun' }, notRunNote(NOT_RUN.action)));

  // ---- reads ----
  const chips = el('div', { class: 'chips' });
  (act.reads || []).forEach((r, i) => {
    const isOut = r.startsWith('$out:');
    chips.appendChild(el('span', { class: 'chip' + (isOut ? ' out' : '') }, r,
      el('b', { onclick: () => { act.reads.splice(i, 1); dirty(); } }, '✕')));
  });
  const addRole = el('select', { onchange: e => {
    if (!e.target.value) return;
    (act.reads = act.reads || []).push(e.target.value); dirty();
  } }, el('option', { value: '' }, '+ role…'),
     ...roles.map(r => el('option', { value: r }, r)));
  const others = flow.actions.filter(a => a.name !== act.name).map(a => a.name);
  const addOut = el('select', {},
    el('option', { value: '' }, '+ $out…'),
    ...others.map(o => el('option', { value: o }, o)));
  addOut.onchange = e => {
    // Capture before the prompt: the select's value is reset by the re-render.
    const from = e.target.value;
    if (!from) return;
    const field = prompt(`which $out field of ${from}?`, 'result');
    if (field) { (act.reads = act.reads || []).push(`$out:${from}.${field.trim()}`); dirty(); }
    else renderInspector();
  };
  form.appendChild(frow('reads', chips, el('div', { class: 'adders' }, addRole, addOut)));

  // ---- writes ----
  const wr = el('div', {});
  for (const r of roles) {
    wr.appendChild(el('div', { class: 'check' },
      el('input', { type: 'checkbox', checked: (act.writes || []).includes(r),
        onchange: e => {
          act.writes = act.writes || [];
          if (e.target.checked) act.writes.push(r);
          else act.writes = act.writes.filter(x => x !== r);
          dirty();
        } }),
      r + ' ', el('span', { class: 'muted' }, '→ ' + flow.roles[r])));
  }
  wr.appendChild(el('div', { class: 'adders' },
    el('button', { onclick: () => {
      const r = prompt('new role name:'); if (!r) return;
      const s = prompt('slot it is remembered in:', r); if (!s) return;
      flow.roles[r.trim()] = s.trim();
      (act.writes = act.writes || []).push(r.trim());
      dirty();
    } }, '+ new role')));
  form.appendChild(frow('writes', wr));

  form.appendChild(frow('write scope', el('select', { onchange: e => {
    act.write_scope = e.target.value; dirty();
  } }, ...['turn', 'flow', 'conversation', 'user'].map(s =>
      el('option', { value: s, selected: act.write_scope === s }, s)))));

  // ---- args ----
  const at = el('table', {});
  for (const [k, v] of Object.entries(act.args || {})) {
    const tr = el('tr', {});
    tr.appendChild(el('td', {}, el('input', { type: 'text', value: k,
      onchange: e => { delete act.args[k]; act.args[e.target.value.trim()] = v; dirty(); } })));
    tr.appendChild(el('td', {}, el('input', { type: 'text', value: v,
      onchange: e => { act.args[k] = e.target.value; dirty(); } })));
    tr.appendChild(el('td', {}, el('b', { class: 'chip', style: 'cursor:pointer;border:none',
      onclick: () => { delete act.args[k]; dirty(); } }, '✕')));
    at.appendChild(tr);
  }
  form.appendChild(frow('args (name → ref; refs must also be in reads)', at,
    el('div', { class: 'adders' }, el('button', { onclick: () => {
      const k = prompt('arg name:'); if (!k) return;
      (act.args = act.args || {})[k.trim()] = '';
      dirty();
    } }, '+ arg'))));
}

// ---- edges (flow handoffs plan) ----
// Where the conversation goes after this action's tool returns: the first edge whose `on` matches
// what the tool did and whose condition holds. `on`, `when` and `forget` are left out of the file at
// their defaults (done, none, nothing), so an action without edges writes no `then` at all.
function edgeTargets() {
  const ids = BOT ? botFlows().map(f => f.id).filter(id => id !== flow.id) : [];
  return ['rest', ...ids];
}

function rolesOfFlow(id) {
  if (id === flow.id) return Object.keys(flow.roles);
  const f = botFlows().find(x => x.id === id);
  return f ? Object.keys(f.roles) : [];
}

function edgeWhenText(w) {
  if (!w) return 'always';
  if (w.when === 'role_is') return `${w.value.role} is ${(w.value.any_of || []).join(' or ')}`;
  return gateText(w);
}

function edgesEditor(act) {
  const box = el('div', { class: 'edges' });
  const edges = act.then || [];
  const tidy = () => { if (!edges.length) delete act.then; else act.then = edges; dirty(); };
  const roles = Object.keys(flow.roles);
  edges.forEach((edge, i) => {
    const row = el('div', { class: 'edge-row' });
    // what the tool did
    row.appendChild(el('select', { title: 'what the tool did', onchange: e => {
      if (e.target.value === 'done') delete edge.on; else edge.on = 'refused';
      tidy();
    } }, el('option', { value: 'done', selected: !edge.on || edge.on === 'done' }, 'done'),
       el('option', { value: 'refused', selected: edge.on === 'refused' }, 'refused')));
    // the condition on a detail
    const kind = edge.when ? edge.when.when : '';
    row.appendChild(el('select', { title: 'a condition on a detail of this flow', onchange: e => {
      const k = e.target.value;
      if (!k) delete edge.when;
      else if (k === 'roles_filled') edge.when = { when: k, value: roles.slice(0, 1) };
      else if (k === 'role_missing') edge.when = { when: k, value: roles[0] || '' };
      else edge.when = { when: 'role_is', value: { role: roles[0] || '', any_of: [] } };
      tidy();
    } }, el('option', { value: '', selected: !kind }, 'always'),
       el('option', { value: 'roles_filled', selected: kind === 'roles_filled' }, 'if filled'),
       el('option', { value: 'role_missing', selected: kind === 'role_missing' }, 'if missing'),
       el('option', { value: 'role_is', selected: kind === 'role_is' }, 'if … is one of')));
    if (kind === 'roles_filled' || kind === 'role_missing' || kind === 'role_is') {
      const current = kind === 'roles_filled' ? (edge.when.value || [])[0]
        : kind === 'role_missing' ? edge.when.value : edge.when.value.role;
      row.appendChild(el('select', { title: 'which detail', onchange: e => {
        const r = e.target.value;
        if (kind === 'roles_filled') edge.when.value = [r];
        else if (kind === 'role_missing') edge.when.value = r;
        else edge.when.value.role = r;
        tidy();
      } }, ...roles.map(r => el('option', { value: r, selected: r === current }, r))));
    }
    if (kind === 'role_is') {
      row.appendChild(el('input', { type: 'text', placeholder: 'values, comma-separated',
        title: 'the values this edge looks for; the model is told to store one of them',
        value: (edge.when.value.any_of || []).join(', '),
        onchange: e => {
          edge.when.value.any_of = e.target.value.split(',').map(s => s.trim()).filter(Boolean);
          tidy();
        } }));
    }
    // the target
    const targets = edgeTargets();
    if (!targets.includes(edge.to)) targets.push(edge.to);
    row.appendChild(el('span', { class: 'muted' }, '→'));
    row.appendChild(el('select', { title: 'the flow that comes next; rest: the bot\'s rest node',
      onchange: e => { edge.to = e.target.value; if (edge.to === 'rest') delete edge.forget; tidy(); } },
      ...targets.map(t => el('option', { value: t, selected: t === edge.to }, t))));
    // up, down, remove
    row.appendChild(el('button', { title: 'try earlier', onclick: () => {
      if (i > 0) { [edges[i - 1], edges[i]] = [edges[i], edges[i - 1]]; tidy(); }
    } }, '↑'));
    row.appendChild(el('button', { title: 'try later', onclick: () => {
      if (i + 1 < edges.length) { [edges[i + 1], edges[i]] = [edges[i], edges[i + 1]]; tidy(); }
    } }, '↓'));
    row.appendChild(el('button', { title: 'remove this edge',
      onclick: () => { edges.splice(i, 1); tidy(); } }, '✕'));
    box.appendChild(row);
    // details of the target to forget on the way
    if (edge.to !== 'rest') {
      const theirs = rolesOfFlow(edge.to);
      const fg = el('div', { class: 'edge-forget' }, el('span', { class: 'muted' }, 'forget on the way: '));
      for (const r of theirs) {
        fg.appendChild(el('label', { class: 'check inline' },
          el('input', { type: 'checkbox', checked: (edge.forget || []).includes(r),
            onchange: e => {
              const now = new Set(edge.forget || []);
              if (e.target.checked) now.add(r); else now.delete(r);
              if (now.size) edge.forget = [...now]; else delete edge.forget;
              tidy();
            } }), r));
      }
      if (!theirs.length) fg.appendChild(el('span', { class: 'muted' }, BOT ? 'that flow has no details' : 'open a bot to pick its details'));
      box.appendChild(fg);
    }
  });
  box.appendChild(el('div', { class: 'adders' }, el('button', { onclick: () => {
    edges.push({ to: edgeTargets()[1] || 'rest' }); tidy();
  } }, '+ edge')));
  return box;
}

function buildFastPathForm(form) {
  const rule = flow.fast_path[sel.index];
  if (!rule) return;
  form.appendChild(frow('match on', el('input', { type: 'text', value: rule.match_on ?? '',
    placeholder: 'empty = the message text',
    onchange: e => { rule.match_on = e.target.value.trim() || null; dirty(); } })));
  form.appendChild(frow('pattern', el('input', { type: 'text', value: rule.pattern ?? '',
    onchange: e => { rule.pattern = e.target.value || null; dirty(); } })));
  const st = el('table', {});
  for (const [k, v] of Object.entries(rule.sets || {})) {
    const tr = el('tr', {});
    tr.appendChild(el('td', {}, el('input', { type: 'text', value: k,
      onchange: e => { delete rule.sets[k]; rule.sets[e.target.value.trim()] = v; dirty(); } })));
    tr.appendChild(el('td', {}, el('input', { type: 'text', value: JSON.stringify(v),
      onchange: e => { try { rule.sets[k] = JSON.parse(e.target.value); dirty(); }
        catch { report({ errors: ['value must be JSON, e.g. "text" or 42'], warnings: [] }); } } })));
    tr.appendChild(el('td', {}, el('b', { class: 'chip', style: 'cursor:pointer;border:none',
      onclick: () => { delete rule.sets[k]; dirty(); } }, '✕')));
    st.appendChild(tr);
  }
  form.appendChild(frow('sets (role → JSON value)', st,
    el('div', { class: 'adders' }, el('button', { onclick: () => {
      const k = prompt('role:'); if (!k) return;
      (rule.sets = rule.sets || {})[k.trim()] = '';
      dirty();
    } }, '+ set'))));
  form.appendChild(frow('reply template', el('select', { onchange: e => {
    rule.reply_template = e.target.value; dirty();
  } }, el('option', { value: '', selected: rule.reply_template === '' }, '(silent — absorb the event)'),
     ...Object.keys(flow.templates).map(k =>
      el('option', { value: k, selected: rule.reply_template === k }, k)),
     ...(flow.templates[rule.reply_template] === undefined && rule.reply_template
        ? [el('option', { value: rule.reply_template, selected: true },
            rule.reply_template + ' (missing!)')] : []))));
}

function buildRolesForm(form) {
  const rt = el('table', {});
  for (const [r, s] of Object.entries(flow.roles)) {
    const tr = el('tr', {});
    tr.appendChild(el('td', {}, el('input', { type: 'text', value: r,
      onchange: e => { const v = flow.roles[r]; delete flow.roles[r];
        const to = e.target.value.trim();
        flow.roles[to] = v;
        // The role's input moves with it: validate refuses an input for a role the flow lacks.
        if (flow.inputs && flow.inputs[r]) { flow.inputs[to] = flow.inputs[r]; delete flow.inputs[r]; }
        dirty(); } })));
    tr.appendChild(el('td', {}, el('input', { type: 'text', value: s,
      onchange: e => { flow.roles[r] = e.target.value.trim(); dirty(); } })));
    tr.appendChild(el('td', {}, el('b', { class: 'chip', style: 'cursor:pointer;border:none',
      onclick: () => { delete flow.roles[r]; setInput(r, null); } }, '✕')));
    rt.appendChild(tr);
  }
  form.appendChild(frow('role → slot', rt, el('div', { class: 'adders' },
    el('button', { onclick: () => {
      const r = prompt('role (a detail the flow collects):'); if (!r) return;
      const s = prompt('slot (the fact key it is remembered under):', r); if (!s) return;
      flow.roles[r.trim()] = s.trim(); dirty();
    } }, '+ role'))));
  if (Object.keys(flow.roles).length) buildInputsForm(form);
}

// What the chat's form asks for each detail (chat-elements plan, CE-4). A role with no input is
// asked for in conversation, as before. `inputs` is left out of the file when no role has one, as
// the server writes it, so an untouched flow stays byte for byte what it was.
const INPUT_KINDS = ['text', 'email', 'date', 'number', 'choice'];
function setInput(role, detail) {
  const inputs = Object.assign({}, flow.inputs || {});
  if (detail) inputs[role] = detail; else delete inputs[role];
  if (Object.keys(inputs).length) flow.inputs = inputs; else delete flow.inputs;
  dirty();
}
function buildInputsForm(form) {
  const box = el('div', { class: 'inputs' });
  for (const r of Object.keys(flow.roles)) {
    const detail = (flow.inputs || {})[r];
    const kind = detail ? detail.input.type : '';
    const row = el('div', { class: 'input-row' });
    row.appendChild(el('span', { class: 'role' }, r));
    row.appendChild(el('select', { onchange: e => {
      const to = e.target.value;
      if (!to) { setInput(r, null); return; }
      const input = to === 'choice'
        ? { type: 'choice', options: detail && detail.input.options ? detail.input.options : [] }
        : { type: to };
      setInput(r, { label: detail ? detail.label : r, input });
    } },
      el('option', { value: '', selected: !kind }, 'asked in conversation'),
      ...INPUT_KINDS.map(k => el('option', { value: k, selected: kind === k }, k))));
    if (detail) {
      row.appendChild(el('input', { type: 'text', value: detail.label, placeholder: 'label',
        title: 'the field\'s label in the chat',
        onchange: e => setInput(r, Object.assign({}, detail, { label: e.target.value.trim() })) }));
    }
    box.appendChild(row);
    if (kind === 'choice') box.appendChild(choiceEditor(r, detail));
  }
  form.appendChild(frow('in the chat (buttons and forms)', box));
  form.appendChild(el('div', { class: 'hint' },
    'A detail with an input gets a field in the chat\'s form; a choice with one detail missing is ' +
    'buttons, or a list past 3. Option ids are stored as the value (letters, digits, _ . -). Saving ' +
    'says where WhatsApp has to show a choice as a list or as numbered text.'));
}
function choiceEditor(role, detail) {
  const options = detail.input.options || [];
  const put = list => setInput(role, { label: detail.label, input: { type: 'choice', options: list } });
  const box = el('div', { class: 'options' });
  options.forEach((o, i) => {
    const change = (key, value) => put(options.map((x, j) => j === i ? Object.assign({}, x, { [key]: value }) : x));
    box.appendChild(el('div', { class: 'option-row' },
      el('input', { type: 'text', value: o.id, placeholder: 'id', class: 'opt-id',
        onchange: e => change('id', e.target.value.trim()) }),
      el('input', { type: 'text', value: o.label, placeholder: 'label', class: 'opt-label',
        onchange: e => change('label', e.target.value.trim()) }),
      el('b', { class: 'chip', style: 'cursor:pointer;border:none',
        onclick: () => put(options.filter((_, j) => j !== i)) }, '✕')));
  });
  box.appendChild(el('div', { class: 'adders' }, el('button', { onclick: () => {
    const label = prompt(`an option for ${role} (what the button says):`); if (!label) return;
    const id = prompt('its id (stored as the value; letters, digits, _ . -):',
      label.trim().toLowerCase().replace(/[^a-z0-9_.-]+/g, '_').replace(/^_+|_+$/g, '').slice(0, 64));
    if (!id) return;
    put(options.concat([{ id: id.trim(), label: label.trim() }]));
  } }, '+ option')));
  return box;
}

function buildRequiredForm(form) {
  const d = el('div', {});
  for (const r of Object.keys(flow.roles)) {
    d.appendChild(el('div', { class: 'check' },
      el('input', { type: 'checkbox', checked: flow.required_roles.includes(r),
        onchange: e => {
          if (e.target.checked) flow.required_roles.push(r);
          else flow.required_roles = flow.required_roles.filter(x => x !== r);
          dirty();
        } }),
      r));
  }
  if (!Object.keys(flow.roles).length)
    d.appendChild(el('span', { class: 'muted' }, 'no roles declared yet'));
  form.appendChild(frow('roles the model is told to collect while they are not filled', d));
}

function buildReplyForm(form) {
  const rt = flow.reply_template;
  const isOut = rt != null && rt.startsWith('$out:');
  const opts = [
    el('option', { value: '::model', selected: rt == null }, '(generate with the model)'),
    el('option', { value: '::silent', selected: rt === '' }, '(silent — say nothing)'),
    ...Object.keys(flow.templates).map(k =>
      el('option', { value: '::t:' + k, selected: rt === k }, 'template: ' + k)),
  ];
  if (isOut) opts.push(el('option', { value: '::out', selected: true }, 'from action: ' + rt));
  form.appendChild(frow('default reply', el('select', { onchange: e => {
    const v = e.target.value;
    if (v === '::model') flow.reply_template = null;
    else if (v === '::silent') flow.reply_template = '';
    else if (v === '::out') return;   // already set; nothing to change
    else flow.reply_template = v.slice(4);
    dirty();
  } }, ...opts)));
  form.appendChild(el('div', { class: 'hint' },
    'to feed the reply from an action, drag the action\'s port onto the green reply node — ' +
    'its output field becomes the message. If that action\'s guard is off on some turn, ' +
    'the model answers instead.'));
}

function buildFollowupForm(form) {
  const on = flow.follow_up_ms != null;
  form.appendChild(frow('follow-up timer',
    el('div', { class: 'check' },
      el('input', { type: 'checkbox', checked: on, onchange: e => {
        flow.follow_up_ms = e.target.checked ? 60000 : null; dirty();
      } }),
      'enabled'),
    on ? el('input', { type: 'number', value: flow.follow_up_ms, min: '1000', step: '1000',
      onchange: e => { flow.follow_up_ms = Number(e.target.value); dirty(); } })
       : el('span', {}, '')));
}

// The flow's description and on/off (FS-6). Both fields are left out of the file when empty or off,
// as the server writes them, so an untouched v1 flow stays byte for byte what it was.
function setAbout(description, disabled) {
  const d = (description || '').trim();
  if (d) flow.description = d; else delete flow.description;
  if (disabled) flow.disabled = true; else delete flow.disabled;
  dirty();
}

function buildAboutForm(form) {
  form.appendChild(frow('what it handles',
    el('textarea', { rows: '4', value: flow.description || '',
      placeholder: 'e.g. The customer wants to return or exchange something they received.',
      onchange: e => setAbout(e.target.value, flow.disabled) })));
  form.appendChild(frow('runs',
    el('div', { class: 'check' },
      el('input', { type: 'checkbox', checked: !flow.disabled,
        onchange: e => setAbout(flow.description, !e.target.checked) }),
      'on (unticked: kept, not run)')));
  form.appendChild(el('div', { class: 'hint' },
    'With several flows, the bot is general until a message is about one of them: it is told ' +
    'what each flow handles from this text, and the classifier picks the flow by it.'));
}

function applyObj() {
  if (!sel || refuseReadOnly()) return;
  const raw = $('objedit').value;
  let v;
  const isText = sel.kind === 'template';
  if (isText) v = raw;
  else {
    try { v = JSON.parse(raw); }
    catch (e) { report({ errors: ['does not parse: ' + e.message], warnings: [] }); return; }
  }
  switch (sel.kind) {
    case 'root':
      flow = v; break;
    case 'action': {
      const i = flow.actions.findIndex(a => a.name === sel.name);
      if (i < 0) return;
      if (v.name !== sel.name) {
        layout[v.name] = layout[sel.name]; delete layout[sel.name]; saveLayout();
        sel = { kind: 'action', name: v.name };
      }
      flow.actions[i] = v; break;
    }
    case 'template': flow.templates[sel.key] = v; break;
    case 'fastpath': flow.fast_path[sel.index] = v; break;
    case 'roles': flow.roles = v; break;
    case 'required': flow.required_roles = v; break;
    case 'reply': flow.reply_template = v; break;
    case 'followup': flow.follow_up_ms = v; break;
    case 'about': setAbout(v.description, v.disabled); break;
  }
  dirty();
  report({ errors: [], warnings: [] }, 'applied — not yet saved');
}

function deleteObj() {
  if (!sel || refuseReadOnly()) return;
  if (sel.kind === 'action') removeAction(sel.name);
  else if (sel.kind === 'template') {
    delete flow.templates[sel.key];
    if (flow.reply_template === sel.key) flow.reply_template = null;
    sel = null; dirty();
  } else if (sel.kind === 'fastpath') {
    flow.fast_path.splice(sel.index, 1);
    sel = null; dirty();
  }
}

// ================= view: pan, zoom, fit =================
function applyView() {
  $('world').style.transform = `translate(${view.x}px, ${view.y}px) scale(${view.z})`;
  $('zoomlvl').textContent = Math.round(view.z * 100) + '%';
  layout['·view·'] = view; saveLayout();
}

function toWorld(cx, cy) {
  return { x: (cx - view.x) / view.z, y: (cy - view.y) / view.z };
}

function zoomAt(cx, cy, factor) {
  const w = toWorld(cx, cy);
  view.z = Math.min(2.5, Math.max(0.15, view.z * factor));
  view.x = cx - w.x * view.z;
  view.y = cy - w.y * view.z;
  applyView();
}

function zoomBy(factor) {
  zoomAt(window.innerWidth / 2, window.innerHeight / 2, factor);
}

/// Fit every node into the window, with room for the side panels.
function fitView() {
  const names = flow ? flow.actions.map(a => a.name)
    .concat(flow.actions.length || flow.reply_template != null ? [MEMORY, REPLY] : []) : [];
  // The panels start below the shell's bar (--top); the canvas itself still starts at the window's top.
  const bar = parseFloat(getComputedStyle(document.body).getPropertyValue('--top')) || 0;
  const margin = { left: 290, right: 400, top: 70 + bar, bottom: 40 };
  const vw = window.innerWidth - margin.left - margin.right;
  const vh = window.innerHeight - margin.top - margin.bottom;
  if (!names.length) { view = { x: margin.left + 40, y: margin.top + 40, z: 1 }; applyView(); return; }
  let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
  for (const n of names) {
    const p = layout[n] || { x: 0, y: 0 };
    minX = Math.min(minX, p.x); minY = Math.min(minY, p.y);
    maxX = Math.max(maxX, p.x + 220); maxY = Math.max(maxY, p.y + 110);
  }
  const bw = maxX - minX, bh = maxY - minY;
  view.z = Math.min(1.25, Math.max(0.15, Math.min(vw / bw, vh / bh)));
  view.x = margin.left + (vw - bw * view.z) / 2 - minX * view.z;
  view.y = margin.top + (vh - bh * view.z) / 2 - minY * view.z;
  applyView();
}

// Paste lands where the cursor last was on the canvas.
$('viewport').addEventListener('pointermove', (e) => {
  lastMouse = toWorld(e.clientX, e.clientY);
});

// Wheel = zoom at the cursor.
$('viewport').addEventListener('wheel', (e) => {
  e.preventDefault();
  zoomAt(e.clientX, e.clientY, e.deltaY < 0 ? 1.12 : 1 / 1.12);
}, { passive: false });

// Drag on empty canvas = pan.
$('viewport').addEventListener('pointerdown', (e) => {
  if (e.button !== 0 && e.button !== 1) return;
  if (e.target.closest('.node')) return;
  e.preventDefault();
  hideCtx();
  const startX = e.clientX, startY = e.clientY;
  const orig = { x: view.x, y: view.y };
  $('viewport').classList.add('panning');
  function move(ev) {
    view.x = orig.x + (ev.clientX - startX);
    view.y = orig.y + (ev.clientY - startY);
    applyView();
  }
  function up() {
    window.removeEventListener('pointermove', move);
    window.removeEventListener('pointerup', up);
    $('viewport').classList.remove('panning');
  }
  window.addEventListener('pointermove', move);
  window.addEventListener('pointerup', up);
});

// ================= context menu =================
function hideCtx() { $('ctx').hidden = true; }
window.addEventListener('click', () => { if (flowsShown()) hideCtx(); });
window.addEventListener('blur', () => { if (flowsShown()) hideCtx(); });

function showCtx(x, y, items) {
  const c = $('ctx');
  c.innerHTML = '';
  for (const it of items) {
    if (it === 'hr') { c.appendChild(document.createElement('hr')); continue; }
    const d = document.createElement('div');
    d.className = it.h ? 'h' : 'i' + (it.danger ? ' danger' : '');
    d.textContent = it.label ?? it.h;
    if (it.fn) d.onclick = () => { hideCtx(); it.fn(); };
    c.appendChild(d);
  }
  c.hidden = false;
  // Keep it on screen.
  c.style.left = Math.min(x, window.innerWidth - c.offsetWidth - 8) + 'px';
  c.style.top = Math.min(y, window.innerHeight - c.offsetHeight - 8) + 'px';
}

$('viewport').addEventListener('contextmenu', (e) => {
  e.preventDefault();
  if (!flow) return;
  const nodeEl = e.target.closest('.node');
  if (!nodeEl) { canvasCtx(e); return; }
  const name = nodeEl.dataset.name;
  if (name === MEMORY) memoryCtx(e);
  else if (name === REPLY) replyCtx(e);
  else nodeCtx(e, name);
});

function memoryCtx(e) {
  showCtx(e.clientX, e.clientY, [
    { h: 'memory' },
    { label: 'connect role → (pick an action)', fn: () => {
        pendingConnect = MEMORY;
        report({ errors: [], warnings: ['click the action that should read a role — Esc cancels'] });
      } },
    { label: 'edit roles → slots', fn: () => select({ kind: 'roles' }) },
    { label: 'edit required roles', fn: () => select({ kind: 'required' }) },
  ]);
}

function replyCtx(e) {
  const items = [
    { h: 'reply' },
    { label: 'edit reply setting', fn: () => select({ kind: 'reply' }) },
  ];
  if (flow.reply_template != null) {
    items.push({ label: `edit template "${flow.reply_template}"`,
      fn: () => select({ kind: 'template', key: flow.reply_template }) });
  }
  showCtx(e.clientX, e.clientY, items);
}

function canvasCtx(e) {
  const w = toWorld(e.clientX, e.clientY);
  showCtx(e.clientX, e.clientY, [
    { h: flow.id },
    { label: '+ action here', fn: () => addAction(w) },
    { label: '+ template', fn: addTemplatePrompt },
    { label: '+ fast-path rule', fn: addFastPathRule },
    'hr',
    { label: 'fit view', fn: fitView },
    { label: 'auto-layout', fn: () => { autoLayout(true); fitView(); } },
    { label: 'edit whole document', fn: () => select({ kind: 'root' }) },
  ]);
}

function nodeCtx(e, name) {
  const act = flow.actions.find(a => a.name === name);
  if (!act) return;
  showCtx(e.clientX, e.clientY, [
    { h: name },
    { label: 'edit', fn: () => select({ kind: 'action', name }) },
    { label: 'rename…', fn: () => {
        const n2 = prompt('new name:', name);
        if (!n2 || n2 === name) return;
        if (flow.actions.some(a => a.name === n2)) { alert('name already used'); return; }
        // Follow every $out ref that points at the old name.
        for (const a of flow.actions) {
          a.reads = (a.reads || []).map(r =>
            r.replace(new RegExp(`^\\$out:${name.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\.`), `$out:${n2}.`));
        }
        act.name = n2;
        layout[n2] = layout[name]; delete layout[name]; saveLayout();
        if (sel && sel.kind === 'action' && sel.name === name) sel = { kind: 'action', name: n2 };
        dirty();
      } },
    { label: 'set component…', fn: () => {
        const c = prompt('component: the name of a tool the bot has:', act.component);
        if (c === null) return;
        act.component = c.trim(); dirty();
      } },
    'hr',
    { label: 'connect → (pick a target)', fn: () => {
        pendingConnect = name;
        report({ errors: [], warnings: [`click the node that should read ${name}'s $out — Esc cancels`] });
      } },
    { label: 'add read…', fn: () => {
        const r = prompt('read (a role name, or $out:action.field):');
        if (!r) return;
        (act.reads = act.reads || []).push(r.trim()); dirty();
      } },
    { label: 'add write…', fn: () => {
        const w = prompt('role this action writes:');
        if (!w) return;
        (act.writes = act.writes || []).push(w.trim()); dirty();
      } },
    { label: 'set guard…', fn: () => {
        const g = prompt('guard JSON:', JSON.stringify(act.when ?? { when: 'always' }));
        if (!g) return;
        try { act.when = JSON.parse(g); dirty(); }
        catch (err) { report({ errors: ['guard does not parse: ' + err.message], warnings: [] }); }
      } },
    'hr',
    { label: 'duplicate', fn: () => {
        let n2 = name + '-copy', i = 2;
        while (flow.actions.some(a => a.name === n2)) n2 = name + '-copy' + i++;
        const copy = JSON.parse(JSON.stringify(act));
        copy.name = n2;
        flow.actions.push(copy);
        const p = layout[name] || { x: 0, y: 0 };
        layout[n2] = { x: p.x + 40, y: p.y + 130 }; saveLayout();
        dirty(); select({ kind: 'action', name: n2 });
      } },
    { label: 'delete', danger: true, fn: () => removeAction(name) },
  ]);
}

// ================= clipboard =================
function uniqueActionName(base) {
  if (!flow.actions.some(a => a.name === base)) return base;
  let n = base + '-copy', i = 2;
  while (flow.actions.some(a => a.name === n)) n = base + '-copy' + i++;
  return n;
}

function copySel(cut) {
  if (!sel) { report({ errors: [], warnings: ['nothing selected to copy'] }); return; }
  const resolved = resolveSel(sel);
  if (!resolved) return;
  clipboardObj = { kind: sel.kind, key: sel.key, data: JSON.parse(JSON.stringify(
    sel.kind === 'template' ? resolved[0] : resolved[0])) };
  // Best effort: put the JSON on the system clipboard too, so it can be
  // pasted into another browser or a file. Reading it back is not attempted —
  // the internal clipboard is the paste source.
  try {
    navigator.clipboard.writeText(
      typeof clipboardObj.data === 'string' ? clipboardObj.data
        : JSON.stringify(clipboardObj.data, null, 2));
  } catch {}
  const what = sel.kind === 'action' ? `action ${sel.name}`
    : sel.kind === 'template' ? `template ${sel.key}` : sel.kind;
  if (cut) { deleteObj(); report({ errors: [], warnings: [] }, `cut ${what}`); }
  else report({ errors: [], warnings: [] }, `copied ${what}`);
}

function pasteClip() {
  if (!clipboardObj || !flow) { report({ errors: [], warnings: ['clipboard is empty'] }); return; }
  const c = clipboardObj;
  switch (c.kind) {
    case 'action': {
      const copy = JSON.parse(JSON.stringify(c.data));
      copy.name = uniqueActionName(copy.name);
      flow.actions.push(copy);
      layout[copy.name] = { x: lastMouse.x, y: lastMouse.y };
      saveLayout();
      dirty(); select({ kind: 'action', name: copy.name });
      break;
    }
    case 'template': {
      let k = c.key || 'pasted', i = 2;
      while (k in flow.templates) k = (c.key || 'pasted') + '-' + i++;
      flow.templates[k] = c.data;
      dirty(); select({ kind: 'template', key: k });
      break;
    }
    case 'fastpath': {
      flow.fast_path.push(JSON.parse(JSON.stringify(c.data)));
      dirty(); select({ kind: 'fastpath', index: flow.fast_path.length - 1 });
      break;
    }
    default:
      report({ errors: [], warnings: [`only actions, templates and fast-path rules paste — clipboard holds "${c.kind}"`] });
      return;
  }
  report({ errors: [], warnings: [] }, 'pasted — Ctrl+Z undoes');
}

// ================= keyboard =================
window.addEventListener('keydown', (e) => {
  // Another tab of the shell is showing: Ctrl+C, Ctrl+S or Delete there are not about a flow.
  if (!flowsShown()) return;
  // Never hijack keys while the user is typing, picking from a list or has text selected.
  const t = e.target;
  const picked = window.getSelection();
  const typing = (t && (t.tagName === 'INPUT' || t.tagName === 'TEXTAREA' || t.tagName === 'SELECT' ||
    t.isContentEditable)) || (picked && !picked.isCollapsed && picked.toString() !== '');

  if (e.key === 'Escape') {
    if (pendingConnect) { pendingConnect = null; report({ errors: [], warnings: [] }); }
    if (laneFocus) { laneFocus = null; drawLanes(); }
    hideCtx();
    return;
  }
  if (typing || !flow) return;

  const mod = e.ctrlKey || e.metaKey;
  // A shared flow open in a bot: copy works, every key that would change or save it is refused.
  if (readOnly && ((mod && ['x', 'v', 'd', 's', 'z', 'y'].includes(e.key.toLowerCase()))
      || ((e.key === 'Delete' || e.key === 'Backspace') && sel))) {
    e.preventDefault(); refuseReadOnly(); return;
  }
  if (mod && e.key.toLowerCase() === 'z' && !e.shiftKey) { e.preventDefault(); undo(); }
  else if (mod && (e.key.toLowerCase() === 'y' || (e.key.toLowerCase() === 'z' && e.shiftKey))) {
    e.preventDefault(); redo();
  }
  else if (mod && e.key.toLowerCase() === 'c') { e.preventDefault(); copySel(false); }
  else if (mod && e.key.toLowerCase() === 'x') { e.preventDefault(); copySel(true); }
  else if (mod && e.key.toLowerCase() === 'v') { e.preventDefault(); pasteClip(); }
  else if (mod && e.key.toLowerCase() === 's') { e.preventDefault(); save(); }
  else if (mod && e.key.toLowerCase() === 'd' && sel && sel.kind === 'action') {
    e.preventDefault();
    const act = flow.actions.find(a => a.name === sel.name);
    if (!act) return;
    const copy = JSON.parse(JSON.stringify(act));
    copy.name = uniqueActionName(copy.name);
    flow.actions.push(copy);
    const p = layout[sel.name] || lastMouse;
    layout[copy.name] = { x: p.x + 40, y: p.y + 130 }; saveLayout();
    dirty(); select({ kind: 'action', name: copy.name });
  }
  else if ((e.key === 'Delete' || e.key === 'Backspace') && sel) {
    e.preventDefault(); deleteObj();
  }
});

// ================= graph =================
// Per bot and flow: the sample flows put the same ids into every bot. The shared flows keep
// the key they always had, so a layout saved before the shell is still found.
function layoutKey() { return 'layout:' + (BOT ? BOT + '/' : '') + selectedId; }
function loadLayout() {
  try { layout = JSON.parse(localStorage.getItem(layoutKey())) || {}; }
  catch { layout = {}; }
  view = layout['·view·'] || { x: 300, y: 80, z: 1 };
  applyView();
}
function saveLayout() {
  try { localStorage.setItem(layoutKey(), JSON.stringify(layout)); } catch {}
}

const MEMORY = '·memory·';
const REPLY = '·reply·';

/// The reply is not an ActionDecl, but in the flow file it IS a data consumer: a
/// template's {placeholders} name slots, and slots trace back to the actions
/// (or to memory) that write them. Drawing it as the terminal node makes the
/// whole flow read left to right. v2 keeps these settings and does not act on
/// them (NOT_RUN.reply): the picture shows what the file says.
function replyEdges() {
  const edges = [];
  if (!flow.actions.length && flow.reply_template == null) return edges;
  const rt = flow.reply_template;
  if (rt === '') return edges;   // silent: nothing flows to the mouth
  const writers = {};
  for (const a of flow.actions) for (const r of a.writes || []) writers[r] = a.name;
  const slotToRole = {};
  for (const [role, slot] of Object.entries(flow.roles)) slotToRole[slot] = role;
  if (rt != null && rt.startsWith('$out:')) {
    // The reply IS an action's output — the green edge is removable.
    const m = /^\$out:([^.]+)\.(.+)$/.exec(rt);
    if (m && flow.actions.some(a => a.name === m[1])) {
      edges.push({ kind: 'replyout', from: m[1], to: REPLY, label: m[2] });
    } else {
      edges.push({ kind: 'mem', from: MEMORY, to: REPLY, label: rt + ' (missing!)' });
    }
  } else if (rt != null) {
    const body = flow.templates[rt] || '';
    const seen = new Set();
    for (const m of body.matchAll(/\{([a-zA-Z0-9_.:$-]+)\}/g)) {
      const slot = m[1];
      if (seen.has(slot)) continue;
      seen.add(slot);
      const role = slotToRole[slot];
      const writer = role && writers[role];
      edges.push({ kind: writer ? 'role' : 'mem', from: writer || MEMORY,
                   to: REPLY, label: slot });
    }
    if (!seen.size) edges.push({ kind: 'mem', from: MEMORY, to: REPLY, label: '' });
  } else {
    // Model-generated replies are grounded in the whole memory frame.
    edges.push({ kind: 'mem', from: MEMORY, to: REPLY, label: 'grounded facts' });
  }
  return edges;
}

function edgesOf() {
  const edges = [];
  const writers = {};
  for (const a of flow.actions) for (const r of a.writes || []) writers[r] = a.name;
  for (const a of flow.actions) {
    (a.reads || []).forEach((read, i) => {
      const m = /^\$out:([^.]+)\.(.+)$/.exec(read);
      if (m) edges.push({ kind: 'out', from: m[1], to: a.name, label: m[2], readIndex: i });
      else if (writers[read]) edges.push({ kind: 'role', from: writers[read], to: a.name, label: read });
      else edges.push({ kind: 'mem', from: MEMORY, to: a.name, label: read });
    });
  }
  return edges;
}

function autoLayout(force) {
  const depth = {};
  const edges = edgesOf().filter(e => e.kind !== 'mem');
  const dependsOn = {};
  for (const a of flow.actions) dependsOn[a.name] = [];
  for (const e of edges) if (dependsOn[e.to]) dependsOn[e.to].push(e.from);
  const seen = new Set();
  function d(n) {
    if (depth[n] !== undefined) return depth[n];
    if (seen.has(n)) return 0;
    seen.add(n);
    const parents = (dependsOn[n] || []).filter(p => p !== MEMORY);
    depth[n] = parents.length ? 1 + Math.max(...parents.map(d)) : 0;
    return depth[n];
  }
  const byLevel = {};
  for (const a of flow.actions) {
    const lv = d(a.name);
    (byLevel[lv] = byLevel[lv] || []).push(a.name);
  }
  for (const [lv, names] of Object.entries(byLevel)) {
    names.forEach((n, i) => {
      if (force || !layout[n]) layout[n] = { x: 200 + lv * 270, y: 60 + i * 135 };
    });
  }
  if (force) { saveLayout(); drawGraph(); }
}

function drawGraph() {
  if (mapMode === 'bot' && BOT) { applyMapMode(); drawBotMap(); return; }
  if (!flow) return;
  applyMapMode();
  if (mapMode === 'lanes') { drawLanes(); return; }
  const world = $('world');
  world.querySelectorAll('.node').forEach(n => n.remove());
  autoLayout(false);

  if (!layout[MEMORY]) layout[MEMORY] = { x: 20, y: 60 };
  // With the test chat open, the map shows the chat's state: which details memory holds, and which
  // actions' gates hold (green) or not (faded).
  const live = chatOpen && tryState ? tryState : null;
  if (flow.actions.length || flow.reply_template != null) {
    const mem = nodeDiv(MEMORY, 'memory', '', 'remembered facts fill the roles', true);
    if (live) {
      const filled = live.slots.filter(s => s.value != null).map(s => s.role);
      const f = document.createElement('div');
      f.className = 'fill';
      f.textContent = filled.length ? 'holds: ' + filled.join(', ') : 'holds nothing yet';
      mem.insertBefore(f, mem.querySelector('.port'));
    }
    world.appendChild(mem);
  }
  for (const a of flow.actions) {
    const guard = a.when ? 'when ' + a.when.when + (a.when.value !== undefined ? `: ${JSON.stringify(a.when.value)}` : '') : '';
    const writes = (a.writes || []).length ? '→ ' + a.writes.join(', ') : '';
    const node = nodeDiv(a.name, a.name, a.component, guard, false, writes);
    const state = live && live.actions.find(x => x.name === a.name);
    if (state) node.classList.add(state.holds ? 'live' : 'idle');
    world.appendChild(node);
  }
  // The terminal node: what the user hears.
  if (flow.actions.length || flow.reply_template != null) {
    if (!layout[REPLY]) {
      const maxX = Math.max(20, ...flow.actions.map(a => (layout[a.name] || {}).x || 0));
      layout[REPLY] = { x: maxX + 270, y: 60 };
    }
    const rt = flow.reply_template;
    const label = rt == null ? 'model-generated'
      : rt === '' ? 'silent — says nothing'
      : rt.startsWith('$out:') ? 'from ' + rt
      : 'template: ' + rt;
    // Anything but "model-generated" is a setting v2 keeps and does not act on.
    const rn = nodeDiv(REPLY, 'reply', '', label, true, rt == null ? '' : 'not run by v2: the model writes the reply');
    rn.classList.add('replynode');
    rn.onclick = () => {
      if (pendingConnect && pendingConnect !== MEMORY) {
        connectReply(pendingConnect); return;
      }
      select({ kind: 'reply' });
    };
    world.appendChild(rn);
  }
  drawEdges();
}

// `note` is the grey line (an action's guard, a fixed node's description), shown as given;
// `writes` is the amber one.
function nodeDiv(name, title, comp, note, pseudo, writes) {
  const div = document.createElement('div');
  div.className = 'node' + (pseudo ? ' pseudo' : '') +
    (sel && sel.kind === 'action' && sel.name === name ? ' sel' : '');
  div.dataset.name = name;
  const pos = layout[name] || { x: 0, y: 0 };
  div.style.left = pos.x + 'px';
  div.style.top = pos.y + 'px';
  // As text, never as markup: every one of these comes from the flow file.
  const line = (tag, cls, text) => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    e.textContent = text;
    div.appendChild(e);
  };
  line('h3', '', title);
  if (comp) line('div', 'comp', comp);
  if (note) line('div', 'guard', note);
  if (writes) line('div', 'writes', writes);
  if (!pseudo) {
    const outp = document.createElement('div');
    outp.className = 'port outp';
    outp.title = 'drag onto another node: it will read this action\'s $out';
    outp.onpointerdown = e => startConnect(e, name);
    const inp = document.createElement('div');
    inp.className = 'port inp';
    div.appendChild(outp); div.appendChild(inp);
    div.onpointerdown = e => startDrag(e, div, name);
    div.onclick = () => {
      if (dragMoved) return;
      if (pendingConnect && pendingConnect !== name) { finishConnect(pendingConnect, name); return; }
      select({ kind: 'action', name });
    };
  } else {
    div.onpointerdown = e => startDrag(e, div, name);
    if (name === MEMORY) {
      // Memory is a source like any other: dragging from here gives an action a role read.
      const outp = document.createElement('div');
      outp.className = 'port outp';
      outp.title = 'drag onto an action: it will read a role from memory';
      outp.onpointerdown = e => startConnect(e, MEMORY);
    div.appendChild(outp);
    }
  }
  return div;
}

let dragMoved = false;
function startDrag(e, div, name) {
  if (e.target.classList.contains('port')) return;
  if (e.button !== 0) return;
  e.preventDefault();
  e.stopPropagation();
  dragMoved = false;
  const startX = e.clientX, startY = e.clientY;
  const orig = { ...(layout[name] || { x: 0, y: 0 }) };
  function move(ev) {
    const dx = (ev.clientX - startX) / view.z, dy = (ev.clientY - startY) / view.z;
    if (Math.abs(dx) + Math.abs(dy) > 3) dragMoved = true;
    layout[name] = { x: orig.x + dx, y: orig.y + dy };
    div.style.left = layout[name].x + 'px';
    div.style.top = layout[name].y + 'px';
    drawEdges();
  }
  function up() {
    window.removeEventListener('pointermove', move);
    window.removeEventListener('pointerup', up);
    saveLayout();
  }
  window.addEventListener('pointermove', move);
  window.addEventListener('pointerup', up);
}

function finishConnect(fromName, toName) {
  pendingConnect = null;
  report({ errors: [], warnings: [] });
  const act = flow.actions.find(a => a.name === toName);
  if (!act) return;
  if (fromName === MEMORY) {
    // From memory: the action reads a role.
    const declared = Object.keys(flow.roles);
    const role = prompt(
      `${toName} will read a role from memory.\n` +
      (declared.length ? `Declared roles: ${declared.join(', ')}\n` : '') +
      `Role name (an undeclared one is declared on the spot):`);
    if (!role) return;
    const r = role.trim();
    if (!(r in flow.roles)) {
      const slot = prompt(`"${r}" is new — which slot is it remembered in?`, r);
      if (!slot) return;
      flow.roles[r] = slot.trim();
    }
    act.reads = act.reads || [];
    if (!act.reads.includes(r)) act.reads.push(r);
    dirty(); select({ kind: 'action', name: toName });
    return;
  }
  const field = prompt(
    `${toName} will read an output of ${fromName}.\n` +
    `Which $out field? (the component's output key, e.g. "found")`);
  if (!field) return;
  act.reads = act.reads || [];
  act.reads.push(`$out:${fromName}.${field.trim()}`);
  dirty(); select({ kind: 'action', name: toName });
}

function startConnect(e, fromName) {
  e.preventDefault(); e.stopPropagation();
  function up(ev) {
    window.removeEventListener('pointerup', up);
    const el = document.elementFromPoint(ev.clientX, ev.clientY);
    const target = el && el.closest('.node');
    if (!target || target.dataset.name === fromName || target.dataset.name === MEMORY) return;
    if (target.dataset.name === REPLY) {
      if (fromName === MEMORY) {
        report({ errors: [], warnings: [
          'a template reply reads {placeholders} in its text — memory feeds it through those, ' +
          'or wire an action into the reply instead'] });
        return;
      }
      connectReply(fromName);
      return;
    }
    finishConnect(fromName, target.dataset.name);
  }
  window.addEventListener('pointerup', up);
}

/// Wiring an action into the reply node: the turn's reply becomes that
/// action's output — reply_template carries the same $out grammar reads use.
function connectReply(fromName) {
  pendingConnect = null;
  const field = prompt(
    `The reply will BE an output of ${fromName}.\n` +
    `Which $out field holds the text? (e.g. "text")`, 'text');
  if (!field) return;
  flow.reply_template = `$out:${fromName}.${field.trim()}`;
  dirty(); select({ kind: 'reply' });
  report({ errors: [], warnings: [] },
    `reply is now fed by ${fromName} — if its guard is off on a turn, the model answers instead`);
}

function nodeRect(name) {
  const el = document.querySelector(`.node[data-name="${CSS.escape(name)}"]`);
  if (!el) return null;
  return { x: el.offsetLeft, y: el.offsetTop, w: el.offsetWidth, h: el.offsetHeight };
}

function drawEdges() {
  const svg = $('edges');
  svg.innerHTML = '';
  // Several lines can join the same two nodes (one per placeholder of a template, one per role an
  // action reads) and they are drawn along the same curve, so their labels are stacked, not overlaid.
  const drawn = {};
  for (const e of edgesOf().concat(replyEdges())) {
    const a = nodeRect(e.from), b = nodeRect(e.to);
    if (!a || !b) continue;
    const x1 = a.x + a.w, y1 = a.y + a.h / 2;
    const x2 = b.x, y2 = b.y + b.h / 2;
    const mx = (x1 + x2) / 2;
    const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    p.setAttribute('d', `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`);
    p.setAttribute('class', e.kind);
    if (e.kind === 'out' || e.kind === 'replyout') {
      p.addEventListener('click', () => {
        if (e.kind === 'replyout') {
          flow.reply_template = null;
          dirty();
          report({ errors: [], warnings: [] },
            'reply no longer fed by an action — back to model-generated. Ctrl+Z undoes');
          return;
        }
        const act = flow.actions.find(x => x.name === e.to);
        act.reads.splice(e.readIndex, 1);
        dirty();
        report({ errors: [], warnings: [] },
          `removed: ${e.to} no longer reads $out:${e.from}.${e.label} — Ctrl+Z undoes`);
      });
      const title = document.createElementNS('http://www.w3.org/2000/svg', 'title');
      title.textContent = 'click to remove this dependency';
      p.appendChild(title);
    }
    svg.appendChild(p);
    const t = document.createElementNS('http://www.w3.org/2000/svg', 'text');
    const pair = e.from + '\u0000' + e.to;
    const above = drawn[pair] = (drawn[pair] || 0) + 1;
    t.setAttribute('x', mx); t.setAttribute('y', (y1 + y2) / 2 - 6 - (above - 1) * 13);
    t.setAttribute('text-anchor', 'middle');
    t.textContent = e.label;
    svg.appendChild(t);
  }
}

function addAction(at) {
  if (!flow) return;
  const name = prompt('action name:');
  if (!name) return;
  if (flow.actions.some(a => a.name === name)) { alert('name already used'); return; }
  flow.actions.push({
    name, component: '', reads: [], writes: [],
    write_scope: 'conversation', args: {}, when: { when: 'always' },
  });
  layout[name] = at ? { x: at.x, y: at.y }
                    : { x: 200, y: 60 + flow.actions.length * 70 };
  saveLayout();
  dirty(); select({ kind: 'action', name });
}

function removeAction(name) {
  const i = flow.actions.findIndex(a => a.name === name);
  if (i < 0) return;
  flow.actions.splice(i, 1);
  delete layout[name]; saveLayout();
  if (sel && sel.kind === 'action' && sel.name === name) sel = null;
  dirty();
  report({ errors: [], warnings: [] },
    `deleted action ${name} — Ctrl+Z undoes; reads pointing at its $out now dangle (the validator names them)`);
}

// ================= validate & save =================
let reportTimer = null;
function report(r, okMsg) {
  const el = $('report'); el.innerHTML = '';
  if (!r) return;
  for (const e of r.errors || []) {
    const d = document.createElement('div'); d.className = 'e'; d.textContent = e;
    el.appendChild(d);
  }
  for (const w of r.warnings || []) {
    const d = document.createElement('div'); d.className = 'w'; d.textContent = w;
    el.appendChild(d);
  }
  if (!(r.errors || []).length && okMsg) {
    const d = document.createElement('div'); d.className = 'k'; d.textContent = okMsg;
    el.appendChild(d);
  }
  clearTimeout(reportTimer);
  if (!(r.errors || []).length && !(r.warnings || []).length) {
    reportTimer = setTimeout(() => { el.innerHTML = ''; }, 4000);
  }
}

async function runValidate() {
  const { status, body } = await api('/api/validate-flow',
    { method: 'POST', body: JSON.stringify(flow) });
  if (status !== 200) { report(failure(status, body, 'validate')); return; }
  report(body, 'valid — no errors');
}

async function save() {
  if (refuseReadOnly()) return;
  // The name can be changed in the whole-document JSON, so it is checked here as well as at "+ flow".
  if (!usableName(flow.id)) { report(badName(flow.id)); return; }
  flow.version = latest === null ? flow.version : latest + 1;
  const { status, body } = await api(`/api/flows/${flow.id}`,
    { method: 'POST', body: JSON.stringify(flow) });
  if (status === 200) {
    reportSaved(await appliedSaid(body),
      `saved as v${body.saved.version}` + (body.default ? ' · ' + body.default : ''), body.warnings);
    open(flow.id);
  } else if (status === 409) {
    latest = body.latest_version;
    report({ errors: [body.error + ' — press Save again to save as v' + (latest + 1)],
             warnings: [] });
  } else {
    report(failure(status, body, 'save'));
  }
}

// Page plan 3h, "Copy into this bot": the shared flow's latest version, read from the library and
// saved into the bot's own folder, where it then stands in for the shared one (S5c); the copy opens.
async function copyIntoBot() {
  if (!readOnly || !BOT) return;
  const id = readOnly.id;
  const got = await api(`/api/flows/${id}`, {}, true);
  if (got.status !== 200) { report(failure(got.status, got.body, `reading the shared flow ${id}`)); return; }
  const { status, body } = await api(`/api/flows/${id}`, { method: 'POST', body: JSON.stringify(got.body) });
  if (status !== 200) { report(failure(status, body, `copying ${id} into ${BOT}`)); return; }
  reportSaved(await appliedSaid(body), `copied ${id} into ${BOT}: ${BOT} now runs its own copy`, body.warnings);
  await open(id);
}

// "Edit in Shared": the shared flows, in the editor without a bot (the shell reloads for it).
function editInShared() {
  if (window.nsShell && window.nsShell.go) window.nsShell.go({ place: 'shared', part: 'flows' });
  else location.assign('/#/shared/flows');
}

// ================= lane map (the default view) =================
// What v2 actually runs, left to right: the details a flow collects, the gate of each action (its
// guard), and the tool that gate offers. Lines join a detail to every gate that names it (dashed: the
// gate holds while the detail is missing) and a gate to its tool. The page lays it out, so nothing
// overlaps and nothing is stored. Click a box to trace what it connects to; double-click to edit it.
// The free canvas is still there ("canvas view") for the v1 parts and drag-to-connect.
// A bot's editor opens on the bot map (flow-editor plan, section 8); the lane map or the canvas,
// whichever was used last, is one click away.
let mapMode = BOT ? 'bot' : localStorage.getItem('flows:map') === 'canvas' ? 'canvas' : 'lanes';
let laneFocus = null;        // 'r:<role>', 'g:<action>' or 't:<action>'
let laneEdges = [];          // [from, to, kind] as last drawn

function setMapMode(m) {
  mapMode = m;
  if (m !== 'bot') try { localStorage.setItem('flows:map', m); } catch {}
  drawGraph();
  if (m === 'canvas') fitView();
}

function applyMapMode() {
  const botMap = mapMode === 'bot' && !!BOT;
  const lanes = !botMap && mapMode === 'lanes' && !!flow;
  $('cmap').hidden = !botMap;
  $('lanes').hidden = !lanes;
  $('viewport').hidden = lanes || botMap;
  $('zoomhud').hidden = lanes || botMap || !flow;
  $('mapbtn').textContent = mapMode === 'lanes' ? 'canvas view' : 'lane map';
  $('cmapbtn').hidden = !BOT || botMap;
  document.querySelectorAll('.canvasonly').forEach(b => { b.hidden = lanes || botMap; });
}

function gateText(w) {
  switch (w.when) {
    case 'always': return 'always';
    case 'never': return 'never';
    case 'roles_filled': return 'when ' + (w.value || []).join(' + ') + ' filled';
    case 'role_missing': return 'while ' + w.value + ' is missing';
    case 'intent_is': return 'intent ' + w.value + ' (never holds in v2)';
  }
  return String(w.when);
}

function laneModel() {
  const edges = [];
  for (const a of flow.actions) {
    const w = a.when || { when: 'always' };
    if (w.when === 'roles_filled') for (const r of (w.value || [])) edges.push(['r:' + r, 'g:' + a.name, 'need']);
    if (w.when === 'role_missing') edges.push(['r:' + w.value, 'g:' + a.name, 'miss']);
    edges.push(['g:' + a.name, 't:' + a.name, 'opens']);
    (a.then || []).forEach((_, i) => edges.push(['t:' + a.name, `e:${a.name}:${i}`, 'then']));
  }
  return edges;
}

// The action a lane key belongs to: `g:act`, `t:act`, or an edge `e:act:<index>`.
const laneAction = key => key.startsWith('e:') ? key.slice(2, key.lastIndexOf(':')) : key.slice(2);

// From a detail: everything it leads to. From a tool: everything it needs. From a gate: both sides.
function traced(edges) {
  if (!laneFocus) return null;
  const s = new Set([laneFocus]);
  const grow = forward => {
    for (let grew = true; grew;) {
      grew = false;
      for (const [a, b] of edges) {
        const [from, to] = forward ? [a, b] : [b, a];
        if (s.has(from) && !s.has(to)) { s.add(to); grew = true; }
      }
    }
  };
  if (laneFocus.startsWith('r:')) grow(true);
  else if (laneFocus.startsWith('t:')) grow(false);
  else for (const [a, b] of edges) if (a === laneFocus || b === laneFocus) { s.add(a); s.add(b); }
  return s;
}

function usedByText() {
  if (!laneFocus) return null;
  if (laneFocus.startsWith('e:')) {
    const a = flow.actions.find(x => x.name === laneAction(laneFocus));
    const e = a && (a.then || [])[Number(laneFocus.slice(laneFocus.lastIndexOf(':') + 1))];
    if (!e) return null;
    return `after ${a.component || a.name} ${e.on === 'refused' ? 'refuses' : 'returns'}`
      + (e.when ? ` and ${edgeWhenText(e.when)}` : '')
      + `, the conversation goes to ${e.to === 'rest' ? 'the rest node' : e.to}`
      + (e.forget && e.forget.length ? `, forgetting ${e.forget.join(', ')}` : '')
      + ' (unless an earlier edge of this action holds)';
  }
  const name = laneFocus.slice(2);
  if (laneFocus.startsWith('r:')) {
    const needs = flow.actions.filter(a => a.when && a.when.when === 'roles_filled' && (a.when.value || []).includes(name));
    const while_ = flow.actions.filter(a => a.when && a.when.when === 'role_missing' && a.when.value === name);
    const tools = needs.map(a => `${a.component || '(no tool)'} via ${a.name}`);
    let t = `${name} (key ${flow.roles[name]}) `;
    if (tools.length) t += 'opens: ' + tools.join(', ');
    if (while_.length) t += (tools.length ? '; ' : '') + 'keeps open while missing: ' + while_.map(a => a.component || a.name).join(', ');
    if (!tools.length && !while_.length) t += flow.required_roles.includes(name)
      ? 'opens no tool: it is only collected (required, so the model is told to ask for it)'
      : 'is used by nothing: an orphan detail';
    return t;
  }
  const a = flow.actions.find(x => x.name === name);
  if (!a) return null;
  const w = a.when || { when: 'always' };
  const needs = w.when === 'roles_filled' ? (w.value || []).join(', ')
    : w.when === 'role_missing' ? `${w.value} to be missing`
    : w.when === 'always' ? 'nothing, it is always offered'
    : w.when === 'never' ? 'nothing, it is never offered'
    : 'an intent, which v2 never has';
  return laneFocus.startsWith('t:')
    ? `${a.component || '(no tool named)'} (action ${a.name}) needs: ${needs}`
    : `gate of ${a.name}: offers ${a.component || '(no tool named)'} ${gateText(w)}`;
}

function laneBox(key, title, lines, onEdit) {
  const d = document.createElement('div');
  d.className = 'lbox';
  d.dataset.key = key;
  const b = document.createElement('b'); b.textContent = title; d.appendChild(b);
  for (const [cls, text] of lines) {
    if (!text) continue;
    const s = document.createElement('small');
    if (cls) s.className = cls;
    s.textContent = text;
    d.appendChild(s);
  }
  d.title = 'click to trace · double-click to edit';
  d.onclick = (e) => { e.stopPropagation(); laneFocus = laneFocus === key ? null : key; drawLanes(); };
  d.ondblclick = (e) => { e.stopPropagation(); onEdit(); };
  return d;
}

function lane(title) {
  const l = document.createElement('div');
  l.className = 'lane';
  const h = document.createElement('h3'); h.textContent = title; l.appendChild(h);
  return l;
}

function addDetail() {
  const r = (prompt('detail (role) name, like email:') || '').trim(); if (!r) return;
  if (r in flow.roles) { report({ errors: [`${r} is already a detail of this flow`], warnings: [] }); return; }
  const s = (prompt('fact key it is remembered under, like customer.email:', r) || '').trim(); if (!s) return;
  flow.roles[r] = s;
  if (confirm(`Is ${r} required? (The model is told to ask for a required detail until it has it.)`))
    flow.required_roles.push(r);
  dirty();
}

function drawLanes() {
  if (!flow || mapMode !== 'lanes') return;
  const edges = laneEdges = laneModel();
  // A focus on a detail or action that is gone (renamed, deleted, another flow opened) is dropped.
  if (laneFocus && !(laneFocus.startsWith('r:') ? laneFocus.slice(2) in flow.roles
      : flow.actions.some(a => a.name === laneAction(laneFocus)))) laneFocus = null;
  const live = chatOpen && tryState ? tryState : null;
  const tr = traced(edges);
  const inner = $('lanesin'); inner.innerHTML = '';
  inner.onclick = () => { if (laneFocus) { laneFocus = null; drawLanes(); } };
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.id = 'lanesvg';
  inner.appendChild(svg);
  const grid = document.createElement('div'); grid.className = 'lanegrid';
  inner.appendChild(grid);
  const mark = (box, key) => {
    if (tr && key === laneFocus) box.classList.add('focus');
    else if (tr && !tr.has(key)) box.classList.add('dim');
    return box;
  };

  const details = lane('Details to collect');
  const selRoles = sel && (sel.kind === 'roles' || sel.kind === 'required');
  for (const [role, slot] of Object.entries(flow.roles)) {
    const required = flow.required_roles.includes(role);
    const st = live && live.slots.find(s => s.role === role);
    const box = laneBox('r:' + role, role, [
      ['key', slot],
      ['', required ? 'required' : 'optional'],
      ['val', st && st.value != null ? '= ' + st.value : ''],
    ], () => select({ kind: 'roles' }));
    if (st && st.value != null) box.classList.add('have');
    else if (st && required) box.classList.add('need');
    if (selRoles) box.classList.add('sel');
    details.appendChild(mark(box, 'r:' + role));
  }
  if (!Object.keys(flow.roles).length) {
    const p = document.createElement('small'); p.className = 'muted'; p.textContent = 'none yet';
    details.appendChild(p);
  }
  const addD = document.createElement('button'); addD.className = 'ladd'; addD.textContent = '+ detail';
  addD.onclick = (e) => { e.stopPropagation(); addDetail(); };
  details.appendChild(addD);

  const gates = lane('Gates');
  const tools = lane('Tools offered');
  for (const a of flow.actions) {
    const w = a.when || { when: 'always' };
    const st = live && live.actions.find(x => x.name === a.name);
    const isSel = sel && sel.kind === 'action' && sel.name === a.name;
    const unknown = (w.when === 'roles_filled' ? (w.value || []) : w.when === 'role_missing' ? [w.value] : [])
      .filter(r => !(r in flow.roles));
    const g = laneBox('g:' + a.name, gateText(w), [
      ['', 'action ' + a.name],
      ['warn', unknown.length ? 'names no detail of this flow: ' + unknown.join(', ') : ''],
      ['warn', w.when === 'intent_is' ? 'v2 has no intents: never offered' : ''],
    ], () => select({ kind: 'action', name: a.name }));
    const t = laneBox('t:' + a.name, a.component || '(no tool named)', [
      ['', 'via ' + a.name],
      ['warn', live && st && !st.in_sample_shop ? 'not in the sample shop' : ''],
    ], () => select({ kind: 'action', name: a.name }));
    if (st) { g.classList.add(st.holds ? 'live' : 'idle'); t.classList.add(st.holds ? 'live' : 'idle'); }
    if (isSel) { g.classList.add('sel'); t.classList.add('sel'); }
    gates.appendChild(mark(g, 'g:' + a.name));
    tools.appendChild(mark(t, 't:' + a.name));
  }
  if (!flow.actions.length) {
    const p = document.createElement('small'); p.className = 'muted';
    p.textContent = 'no actions: the flow offers no tools, it only collects details';
    gates.appendChild(p);
  }
  const addA = document.createElement('button'); addA.className = 'ladd'; addA.textContent = '+ action';
  addA.onclick = (e) => { e.stopPropagation(); addAction(); };
  gates.appendChild(addA);
  grid.append(details, gates, tools);

  // Where the conversation goes after each tool: shown only when some action has an edge.
  if (flow.actions.some(a => (a.then || []).length)) {
    const then = lane('Then');
    const known = new Set(botFlows().map(f => f.id));
    for (const a of flow.actions) {
      (a.then || []).forEach((e, i) => {
        const key = `e:${a.name}:${i}`;
        const box = laneBox(key, '→ ' + e.to, [
          ['', (e.on === 'refused' ? 'if refused' : 'when done') + (e.when ? ', if ' + edgeWhenText(e.when) : '')],
          ['', e.forget && e.forget.length ? 'forgets ' + e.forget.join(', ') : ''],
          ['warn', BOT && e.to !== 'rest' && !known.has(e.to) ? 'no such flow here: when this edge matches, nothing switches and later edges are not tried' : ''],
        ], () => select({ kind: 'action', name: a.name }));
        then.appendChild(mark(box, key));
      });
    }
    grid.classList.add('four');
    grid.append(then);
  }

  // The v1 parts v2 keeps but does not run: counted here, edited from the list on the left.
  const parts = [];
  const nt = Object.keys(flow.templates || {}).length;
  if (nt) parts.push(`${nt} template${nt > 1 ? 's' : ''}`);
  if ((flow.fast_path || []).length) parts.push(`${flow.fast_path.length} fast-path rule${flow.fast_path.length > 1 ? 's' : ''}`);
  if (flow.reply_template != null) parts.push('a reply template');
  if (flow.follow_up_ms != null) parts.push('a follow-up timer');
  if (parts.length) {
    const n = document.createElement('div'); n.id = 'lanenotrun';
    n.textContent = 'Stored from v1, not run by v2: ' + parts.join(', ') + ' (listed on the left).';
    inner.appendChild(n);
  }

  const u = $('usedby');
  const text = usedByText();
  u.textContent = text || 'Click a box to trace what it connects to · double-click to edit it';
  u.classList.toggle('hint', !text);
  requestAnimationFrame(drawLaneEdges);
}

function drawLaneEdges() {
  const svg = $('lanesvg'); const inner = $('lanesin');
  if (!svg || !inner || $('lanes').hidden) return;
  svg.innerHTML = '';
  const base = inner.getBoundingClientRect();
  const tr = traced(laneEdges);
  for (const [from, to, kind] of laneEdges) {
    const A = inner.querySelector(`.lbox[data-key="${CSS.escape(from)}"]`);
    const B = inner.querySelector(`.lbox[data-key="${CSS.escape(to)}"]`);
    if (!A || !B) continue;
    const a = A.getBoundingClientRect(), b = B.getBoundingClientRect();
    const x1 = a.right - base.left, y1 = a.top + a.height / 2 - base.top;
    const x2 = b.left - base.left, y2 = b.top + b.height / 2 - base.top;
    const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    p.setAttribute('d', `M${x1},${y1} C${x1 + 28},${y1} ${x2 - 28},${y2} ${x2},${y2}`);
    const on = tr && tr.has(from) && tr.has(to);
    p.setAttribute('class', [kind === 'miss' || kind === 'then' ? kind : '', on ? 'on' : tr ? 'off' : ''].join(' ').trim());
    svg.appendChild(p);
  }
}
// The lanes change width when a side panel opens or the window is resized; the lines follow.
new ResizeObserver(() => requestAnimationFrame(drawLaneEdges)).observe($('lanes'));

// ================= bot map =================
// Every flow of the bot together (flow-editor plan, section 8), drawn as a state machine: the
// flows are states, Jev decides between them, a flow's handoffs are its own transitions, and the
// details they keep are shared in memory where flows name the same fact key. With the test chat open,
// each turn shows the path it took; the stepper shows earlier turns of this chat again.
let botDefs = new Map();   // id -> the latest saved version of each bot flow
let botOff = [];           // ids of flows switched off
let botSetup = null;       // {tools, min_confidence, classifier} from /api/try/setup
let mapTurns = [];             // [{text, out}] — this chat's turns, as /api/try/turn answered them
let mapTurnIx = -1;
let mapEdges = [];             // [{from, to, cls, label, width}] as last drawn

async function loadBotFlows(listBody) {
  const want = new Map(listBody.flows.map(f => [f.id, f.latest_version]));
  for (const id of [...botDefs.keys()]) if (!want.has(id)) botDefs.delete(id);
  for (const [id, version] of want) {
    if (botDefs.get(id)?.version === version) continue;
    const { status, body } = await api(`/api/flows/${id}`);
    if (status === 200) botDefs.set(id, body);
  }
  botOff = listBody.off || [];
  const { status, body } = await api('/api/try/setup', { method: 'POST', body: '{}' });
  botSetup = status === 200 ? Object.assign({ known: true }, body) : null;
}

// The flows as the test chat would run them: the open flow as it is in the editor, the rest as saved.
function botFlows() {
  const defs = new Map(botDefs);
  if (flow) defs.set(flow.id, flow);
  return [...defs.values()].sort((a, b) => a.id.localeCompare(b.id));
}

const WHY = {
  switched: 'switched to the flow Jev named',
  unchanged: 'stayed: Jev named what was already on',
  kept_waiting: 'kept: waiting for the customer to confirm',
  kept_low_confidence: 'kept: no option reached the threshold',
  kept_on_error: 'kept: Jev did not answer',
  ended: 'ended: back to the rest node, nothing paused',
  interrupted: 'interrupted: a side question left the flow, which is paused',
  no_classifier: 'no classifier: nothing switches',
  handed_off: 'handed off: an edge of the flow fired after its tool returned',
};

// A decision's reason in words. One that put the paused flow on again reads "resumed", whatever its
// reason: a return that leaves another waiting flow is recorded as interrupted.
function whyText(d) {
  if (d.resumed) return 'resumed: back to the paused flow'
    + (d.why === 'interrupted' ? ', and the flow left is paused in its place' : '');
  return WHY[d.why] || d.why;
}

// The pause the next turn starts with, in words.
function pauseText(p) {
  return `paused, ${p.turns_left} turn${p.turns_left === 1 ? '' : 's'} left (until turn ${p.last_turn})`;
}

function mapBox(key, title, lines, cls) {
  const d = laneBox(key, title, lines, () => {});
  d.onclick = null; d.ondblclick = null; d.title = '';
  if (cls) d.className += ' ' + cls;
  return d;
}

function chipsOf(f, values) {
  const row = document.createElement('div'); row.className = 'chips';
  for (const [role, slot] of Object.entries(f.roles)) {
    const c = document.createElement('span');
    const v = values ? values.get(slot) : undefined;
    c.className = 'chip' + (f.required_roles.includes(role) ? ' req' : '') + (v != null ? ' have' : '');
    c.textContent = v != null ? role + ' ✓' : role;
    c.title = `fact key ${slot}` + (f.required_roles.includes(role) ? ' · required' : ' · optional')
      + (v != null ? ` · ${v}` : '');
    row.appendChild(c);
  }
  return row;
}

// The bot's flows as one state machine (owner, 4 Dec): every flow is a state inside one block, the
// bot. With a turn shown, an arrow brings the message to the state it arrived in; from there it goes to
// Jev, and Jev's answer fans back out to the states it scored, the width of each arrow its probability
// and the one it picked solid. A flow's own handoffs are the gray arrows between states. Tools a state
// unlocks are listed in it; the details it keeps are its chips, and the memory band below shares them.
function drawBotMap() {
  const inner = $('cmapin');
  if (!inner || $('cmap').hidden) return;
  inner.innerHTML = '';
  const flows = botFlows();
  // The open flow counts as the editor has it; the others as saved.
  const runs = f => flow && f.id === flow.id ? !f.disabled : !f.disabled && !botOff.includes(f.id);
  const running = flows.filter(runs);
  const single = running.length === 1;
  const isOff = f => !running.includes(f);
  const setup = botSetup || { known: false, tools: [], min_confidence: null, classifier: false };
  const turn = mapTurnIx >= 0 ? mapTurns[mapTurnIx] : null;
  const out = turn ? turn.out : null;

  // What the shown turn left: the flow on, Jev's answer, the tools it called, the facts in memory.
  const onAfter = out ? (out.after.on ?? null) : undefined;
  const probs = out && out.flow ? out.flow.probabilities || {} : {};
  const called = new Set(out ? out.steps.filter(s => s.kind === 'called').map(s => s.text.split(' ')[0]) : []);
  const offered = new Set(out ? out.after.offered : []);
  const values = out ? new Map([
    ...out.after.slots.filter(s => s.value != null).map(s => [s.slot, s.value]),
    ...out.after.other_facts.map(f => [f.key, typeof f.value === 'string' ? f.value : JSON.stringify(f.value)]),
  ]) : null;
  const pct = id => Object.hasOwn(probs, id) ? (probs[id] / 1000).toFixed(2) : null;

  // The rest node: the bot's rest flow when it runs, else the general bot. No flow on means resting.
  const restId = (out ? out.rest : setup.rest) || null;
  const restFlow = restId && running.some(f => f.id === restId) ? restId : null;
  const restKey = restFlow ? 'm:' + restFlow : 'm:general';
  const keyOf = id => id == null ? restKey : 'm:' + id;
  // Jev's options as states: "general" is no flow (the rest node), "closing" its own small state.
  const optionKey = k => k === 'general' ? restKey : k === 'closing' ? 'm:closing' : 'm:' + k;

  // Handoffs: every action's edges. They act only when two or more flows run, from a running flow
  // to a running one; the others are drawn dashed.
  const handoffs = [];
  for (const f of flows) for (const a of f.actions) (a.then || []).forEach(e => {
    const target = e.to === 'rest' ? null : flows.find(g => g.id === e.to);
    const known = e.to === 'rest' || !!target;
    const toKey = e.to === 'rest' ? restKey : 'm:' + e.to;
    const inert = single || isOff(f) || !known || (target && isOff(target)) || toKey === 'm:' + f.id;
    handoffs.push({ f, a, e, toKey, known, inert });
  });

  // The bar: which turn is shown, or how to get one.
  const bar = document.createElement('div'); bar.className = 'cmapbar';
  if (mapTurns.length) {
    const prev = el('button', { title: 'the turn before', onclick: () => { mapTurnIx = Math.max(0, mapTurnIx - 1); drawBotMap(); } }, '‹');
    const next = el('button', { title: 'the turn after', onclick: () => { mapTurnIx = Math.min(mapTurns.length - 1, mapTurnIx + 1); drawBotMap(); } }, '›');
    prev.disabled = mapTurnIx <= 0; next.disabled = mapTurnIx >= mapTurns.length - 1;
    const label = document.createElement('span');
    label.append('turn ', el('b', {}, String(mapTurnIx + 1)), ' of ' + mapTurns.length + ' of this test chat');
    bar.append(prev, label, next);
  } else if (!flows.length) {
    bar.textContent = 'No flows yet. Add one with "+ flow", or open the test chat and press "load sample flows".';
  } else {
    bar.textContent = 'Open the test chat and send a message: each turn shows where the message arrived, what Jev made of it, and where the chat went.';
  }
  bar.appendChild(el('span', { class: 'smlegend' },
    el('i', { class: 'lg now' }), 'the message', el('i', { class: 'lg jev' }), 'Jev, width = probability',
    el('i', { class: 'lg hand' }), 'a flow\'s own handoff'));
  inner.appendChild(bar);

  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.id = 'cmapsvg';
  inner.appendChild(svg);

  // Where this turn's message came in: the state the chat was in when it arrived. With a turn shown,
  // the message sits just above that state (placed once the states have their places); without one,
  // above the bot, on its way to Jev.
  const before = out ? keyOf(out.before.on ?? null) : null;
  const after = out ? keyOf(onAfter) : null;
  const now = document.createElement('div'); now.className = 'smnow'; now.dataset.key = 'now';
  if (turn) {
    now.append(el('b', {}, `turn ${out.turn}`), ' "' + turn.text + '"');
    now.classList.add('placed');
    now.dataset.at = before;
    inner.appendChild(now);
  } else {
    now.textContent = 'a message';
    now.classList.add('idle');
    const top = document.createElement('div'); top.className = 'smtop';
    top.appendChild(now);
    inner.appendChild(top);
  }

  const row = document.createElement('div'); row.className = 'smrow';
  inner.appendChild(row);
  const block = document.createElement('div'); block.className = 'smblock';
  block.appendChild(el('div', { class: 'smname' }, (BOT || 'the bot') + ' bot'));
  const states = document.createElement('div'); states.className = 'smstates';
  block.appendChild(states);
  row.appendChild(block);

  const flowTools = new Set(running.flatMap(f => f.actions.map(a => a.component)));
  const generalTools = setup.tools.filter(tn => !flowTools.has(tn));
  const stateClass = key => out ? [key === after ? 'on' : '', key === before && key !== after ? 'was' : ''].join(' ') : '';
  const addProb = (box, id) => { if (pct(id)) box.querySelector('b').append(el('span', { class: 'prob' }, pct(id))); };
  const unlocks = (tools, lines) => {
    if (!tools.length) return;
    lines.push(['', 'unlocks: ' + tools.join(', ')]);
    const missing = tools.filter(tn => setup.known && !setup.tools.includes(tn));
    if (missing.length) lines.push(['warn', 'not in the sample shop: ' + missing.join(', ')]);
    const ran = tools.filter(tn => called.has(tn));
    if (ran.length) lines.push(['val', 'ran this turn: ' + ran.join(', ')]);
  };

  // The general bot is a state only when it is the rest node; with a rest flow, "general" is that flow.
  if (!single && !restFlow) {
    const lines = [['', 'answers when no flow is on'],
      ['', running.length ? 'tells the customer it can help with: ' + running.map(f => f.id).join(', ') : 'no flows: it answers everything']];
    unlocks(generalTools, lines);
    const gen = mapBox('m:general', 'general bot · rest node', lines, 'rest ' + stateClass('m:general'));
    addProb(gen, 'general');
    states.appendChild(gen);
  }
  const ordered = [...flows].sort((a, b) => (b.id === restFlow) - (a.id === restFlow));
  for (const f of ordered) {
    const desc = (f.description || '').trim();
    const lines = [['', desc ? (desc.length > 90 ? desc.slice(0, 87) + '…' : desc) : 'no description: Jev sees only its name']];
    if (isOff(f)) lines.unshift(['warn', 'switched off']);
    if (out && out.paused && out.paused.flow === f.id) lines.unshift(['now', pauseText(out.paused)]);
    if (restId === f.id && f.id !== restFlow) lines.push(['warn', 'named as the rest node, but it does not run']);
    const tools = [...new Set(f.actions.map(a => a.component))];
    if (f.id === restFlow) tools.push(...generalTools.filter(tn => !tools.includes(tn)));
    unlocks(tools, lines);
    for (const h of handoffs.filter(h => h.f === f)) {
      lines.push([!h.known ? 'warn' : '', `→ ${h.e.to}: after ${h.a.name} ${h.e.on === 'refused' ? 'refuses' : 'is done'}`
        + (h.e.when ? ', if ' + edgeWhenText(h.e.when) : '')
        + (h.e.forget && h.e.forget.length ? ', forgets ' + h.e.forget.join(', ') : '')
        + (!h.known ? ' (no such flow)' : '')]);
    }
    const title = f.id + (f.id === restFlow ? ' · rest node' : '') + (flow && f.id === flow.id ? ' · open' : '');
    const box = mapBox('m:' + f.id, title, lines,
      [isOff(f) ? 'off' : '', f.id === restFlow ? 'rest' : '', stateClass('m:' + f.id)].join(' ').trim());
    addProb(box, f.id);
    if (Object.keys(f.roles).length) box.appendChild(chipsOf(f, values));
    box.style.cursor = 'pointer';
    box.title = (desc ? desc + '\n\n' : '') + 'click: open this flow in the lane map';
    box.onclick = () => {
      if (flow && flow.id === f.id) { setMapMode('lanes'); return; }
      if (!okToDiscard()) return;
      open(f.id).then(() => { if (flow && flow.id === f.id) setMapMode('lanes'); });
    };
    box.onmouseenter = () => highlight('m:' + f.id);
    box.onmouseleave = () => highlight(null);
    states.appendChild(box);
  }
  if (!single && running.length) {
    const closing = mapBox('m:closing', 'closing', [['', 'the customer is done: back to the rest node, nothing paused']],
      'small ' + (out && out.flow && out.flow.why === 'ended' ? 'on' : ''));
    addProb(closing, 'closing');
    states.appendChild(closing);
  }
  if (!flows.length) states.appendChild(mapBox('m:none', 'no flows', [['', 'the general bot answers everything']], 'planned'));

  // Jev, outside the bot: every message goes to it, and its answer comes back in.
  const side = document.createElement('div'); side.className = 'smside';
  const jev = document.createElement('div'); jev.className = 'smjev' + (out && out.flow && Object.keys(probs).length ? ' on' : '') + (single ? ' idle' : '');
  jev.dataset.key = 'jev';
  const jin = document.createElement('div');
  jin.append(el('b', {}, 'Jev'), el('small', {}, setup.known ? 'needs ≥ ' + (setup.min_confidence / 1000).toFixed(2) : 'needs ?'));
  jev.appendChild(jin);
  side.appendChild(jev);
  const jlines = [];
  if (out && out.flow) jlines.push(['now', (Object.keys(probs).length ? '' : 'not asked this turn: ') + whyText(out.flow)]);
  else if (out) jlines.push(['', 'nothing to decide this turn']);
  jlines.push(['', single ? 'one running flow: it is always on, and Jev is not asked'
    : !setup.known ? 'could not read the test chat setup'
    : setup.classifier ? 'reads each message and scores every flow, the general bot and closing'
    : 'no classifier: set OPENROUTER_API_KEY']);
  jlines.push(['warn', 'test chat only: ns-app runs at most one flow (D4, D5)']);
  for (const [cls, text] of jlines) side.appendChild(el('small', { class: cls }, text));
  row.appendChild(side);

  // Memory and storage, under the bot.
  const band = document.createElement('div'); band.className = 'cband';
  const keys = new Map();
  for (const f of flows) for (const [role, slot] of Object.entries(f.roles)) {
    if (!keys.has(slot)) keys.set(slot, []);
    if (!keys.get(slot).includes(f.id)) keys.get(slot).push(f.id);
  }
  const mem = mapBox('mem', 'Memory: details are facts about the customer', [
    ['', 'A flow asks for the keys it names. A key two flows share is filled once, for both.'],
  ], out && values && values.size ? 'on' : '');
  const mkeys = document.createElement('div'); mkeys.className = 'mkeys';
  for (const [slot, users] of [...keys].sort((a, b) => a[0].localeCompare(b[0]))) {
    const k = document.createElement('div'); k.className = 'mkey'; k.dataset.key = slot; k.dataset.flows = users.join(' ');
    const c = document.createElement('code'); c.textContent = slot; k.appendChild(c);
    if (users.length > 1) k.append(' ', el('span', { class: 'shared' }, 'shared'));
    k.appendChild(el('small', {}, 'used by ' + users.join(', ')));
    if (values && values.has(slot)) k.appendChild(el('small', { class: 'val' }, values.get(slot)));
    k.onmouseenter = () => highlight('k:' + slot);
    k.onmouseleave = () => highlight(null);
    mkeys.appendChild(k);
  }
  if (values) for (const [key, v] of values) if (!keys.has(key)) {
    const k = document.createElement('div'); k.className = 'mkey'; k.dataset.key = key; k.dataset.flows = '';
    const c = document.createElement('code'); c.textContent = key; k.appendChild(c);
    k.appendChild(el('small', {}, 'no flow names it'));
    k.appendChild(el('small', { class: 'val' }, v));
    mkeys.appendChild(k);
  }
  if (!mkeys.children.length) mkeys.appendChild(el('span', { class: 'muted' }, 'no flow names a detail'));
  mem.appendChild(mkeys);
  band.appendChild(mem);
  band.appendChild(mapBox('sto', 'Storage', [
    ['', 'conversation log: every turn, replayable'],
    ['', 'sample shop: made-up customers and orders the tools read'],
  ]));
  inner.appendChild(band);

  // Arrows, drawn once the boxes have their places: {from, to, cls, label, width}.
  const edges = [];
  // A flow's own handoffs, one arrow per pair, dashed when none of them can act.
  const pairs = new Map();
  for (const h of handoffs) {
    if (h.toKey === 'm:' + h.f.id) continue;
    const k = 'm:' + h.f.id + '\n' + h.toKey;
    const p = pairs.get(k) || { from: 'm:' + h.f.id, to: h.toKey, inert: true };
    p.inert &&= h.inert;
    pairs.set(k, p);
  }
  for (const p of pairs.values()) edges.push({ from: p.from, to: p.to, cls: 'hand' + (p.inert ? ' dash' : '') + (out ? ' faint' : '') });
  if (!single && running.length) edges.push({ from: 'm:closing', to: restKey, cls: 'hand dash' + (out ? ' faint' : '') });
  if (out) {
    edges.push({ from: 'now', to: before, cls: 'now' });
    let prev = before;
    (out.decisions || []).forEach((d, i) => {
      const scored = Object.entries(d.probabilities || {});
      const next = d.why === 'ended' ? 'm:closing' : keyOf(d.on ?? null);
      if (i === 0 && scored.length) {
        // Jev was asked: the message goes to it, and its answer fans back out.
        edges.push({ from: prev, to: 'jev', cls: 'now' });
        for (const [k, p] of scored) {
          const key = optionKey(k);
          const won = key === next;
          if (!won && p === 0) continue;
          edges.push({ from: 'jev', to: key, cls: won ? 'jev win' : 'jev', width: 1 + 5 * p / 1000,
            label: (p / 1000).toFixed(2) + (won ? ' · ' + (d.resumed ? 'resumed' : d.why.replace(/_/g, ' ')) : '') });
        }
        if (d.why === 'ended') edges.push({ from: 'm:closing', to: restKey, cls: 'now' });
      } else if (next !== prev) {
        edges.push({ from: prev, to: next, cls: 'now', label: d.resumed ? 'resumed' : d.why.replace(/_/g, ' ') });
      }
      prev = d.why === 'ended' ? restKey : next;
    });
  } else if (!single && running.length) {
    // No turn yet: every message goes to Jev, which can pick any state.
    edges.push({ from: 'now', to: 'jev', cls: 'now faint' });
    for (const key of [...states.querySelectorAll('.lbox')].map(b => b.dataset.key))
      edges.push({ from: 'jev', to: key, cls: 'jev faint' });
  }
  mapEdges = edges;
  requestAnimationFrame(drawBotEdges);
}

// A point on a cubic curve, for an arrow's label.
function bezierAt(p, t) {
  const u = 1 - t;
  return [0, 1].map(i => u * u * u * p[0][i] + 3 * u * u * t * p[1][i] + 3 * u * t * t * p[2][i] + t * t * t * p[3][i]);
}

function drawBotEdges() {
  const svg = $('cmapsvg'); const inner = $('cmapin');
  if (!svg || !inner || $('cmap').hidden) return;
  svg.innerHTML = '<defs><marker id="cmaparrow" viewBox="0 0 8 8" refX="7" refY="4" markerWidth="6" markerHeight="6"'
    + ' markerUnits="userSpaceOnUse" orient="auto-start-reverse"><path d="M0,0 L8,4 L0,8 z"/></marker></defs>';
  const base = inner.getBoundingClientRect();
  const box = key => inner.querySelector(`[data-key="${CSS.escape(key)}"]`);
  // The message, just above the state it arrived in.
  const now = inner.querySelector('.smnow.placed');
  const at = now && box(now.dataset.at);
  if (at) {
    const q = at.getBoundingClientRect();
    now.style.left = (q.left - base.left + 10) + 'px';
    now.style.top = (q.top - base.top - 50) + 'px';
    now.style.maxWidth = Math.max(160, q.width - 20) + 'px';
  }
  const labels = [];
  for (const e of mapEdges) {
    const A = box(e.from), B = box(e.to);
    if (!A || !B) continue;
    const a = A.getBoundingClientRect(), b = B.getBoundingClientRect();
    const r = q => ({ l: q.left - base.left, r: q.right - base.left, t: q.top - base.top, b: q.bottom - base.top,
      x: q.left + q.width / 2 - base.left, y: q.top + q.height / 2 - base.top });
    const P = r(a), Q = r(b);
    let pts;
    if (e.from === e.to) {
      // The same state again: a loop off its right side.
      pts = [[P.r, P.t + 18], [P.r + 46, P.t - 10], [P.r + 46, P.t + 46], [P.r, P.t + 30]];
    } else if (e.from === 'now') {
      pts = [[P.x, P.b], [P.x, P.b + 30], [Q.x, Q.t - 40], [Q.x, Q.t]];
    } else if (Q.l >= P.r - 4) {
      const d = Math.max(30, (Q.l - P.r) / 2);
      pts = [[P.r, P.y], [P.r + d, P.y], [Q.l - d, Q.y], [Q.l, Q.y]];
    } else if (P.l >= Q.r - 4) {
      // Leftwards (Jev's answers): into the state's top right, so the arrow does not cut the states.
      const tx = Math.min(Q.r - 24, Q.x + Q.r - Q.l);
      pts = [[P.l, P.y], [P.l - 60, P.y], [tx, Q.t - 50], [tx, Q.t]];
    } else if (Q.t >= P.b) {
      pts = [[P.x, P.b], [P.x, P.b + 30], [Q.x, Q.t - 30], [Q.x, Q.t]];
    } else {
      pts = [[P.x, P.t], [P.x, P.t - 30], [Q.x, Q.b + 30], [Q.x, Q.b]];
    }
    const p = document.createElementNS('http://www.w3.org/2000/svg', 'path');
    p.setAttribute('d', `M${pts[0]} C${pts[1]} ${pts[2]} ${pts[3]}`);
    p.setAttribute('class', e.cls);
    if (e.width) p.style.strokeWidth = e.width.toFixed(1);
    p.setAttribute('marker-end', 'url(#cmaparrow)');
    svg.appendChild(p);
    // Jev's numbers sit where its arrow lands, on the state they score; others along the arrow.
    if (e.label) labels.push([e.from === 'jev' ? [pts[3][0] + 2, pts[3][1] - 4]
      : bezierAt(pts, e.from === e.to ? .5 : .72), e.label, e.cls]);
  }
  // Labels last, over every line.
  for (const [[x, y], text, cls] of labels) {
    const t = document.createElementNS('http://www.w3.org/2000/svg', 'text');
    t.setAttribute('x', x + 4); t.setAttribute('y', y - 4);
    t.setAttribute('class', 'lbl ' + cls);
    t.textContent = text;
    svg.appendChild(t);
  }
}
new ResizeObserver(() => requestAnimationFrame(drawBotEdges)).observe($('cmap'));

// Hovering a flow marks the memory keys it names; hovering a key marks the flows that name it.
function highlight(what) {
  const inner = $('cmapin');
  inner.querySelectorAll('.hl, .mkey.dim').forEach(e => e.classList.remove('hl', 'dim'));
  if (!what) return;
  const keys = [...inner.querySelectorAll('.mkey')];
  if (what.startsWith('m:')) {
    const id = what.slice(2);
    for (const k of keys) k.classList.add(k.dataset.flows.split(' ').includes(id) ? 'hl' : 'dim');
  } else {
    const k = keys.find(k => k.dataset.key === what.slice(2));
    if (!k) return;
    k.classList.add('hl');
    for (const id of k.dataset.flows.split(' ').filter(Boolean))
      inner.querySelector(`.lbox[data-key="m:${CSS.escape(id)}"]`)?.classList.add('hl');
  }
}

// ================= test chat (right, in place of the inspector) =================
// Each request carries the flow as it is in the editor, saved or not. The server runs one real engine
// turn on the configured model, with a made-up shop's three tools and nothing else, and answers with
// what the flow made of the chat's memory before and after the turn (try_chat.rs).
let chatOpen = false;
let tryState = null;          // the server's last view: slots, actions, offered, missing, note
let chatBusy = false;
// The made-up customer's chat id, kept for this browser tab (S5f): switching the bot reloads the
// page, and the same customer then talks to the next bot, which reads what they told the last one.
// "new chat" makes a new one.
const CHAT_KEY = 'ns_try_chat';
const newChatId = () => 'c' + Math.random().toString(36).slice(2, 10);
let chatId = sessionStorage.getItem(CHAT_KEY) || newChatId();
sessionStorage.setItem(CHAT_KEY, chatId);

function toggleChat() {
  chatOpen = !chatOpen;
  $('chat').hidden = !chatOpen;
  $('chatbtn').classList.toggle('primary', chatOpen);
  if (chatOpen) {
    if (sel) { sel = null; renderTree(); }
    $('right').hidden = true;
    refreshTryState();
    $('chatin').focus();
  } else {
    tryState = null;
    drawGraph();
    renderInspector();
  }
}

function chatLine(cls, text) {
  const d = document.createElement('div');
  d.className = 'msg ' + cls;
  d.textContent = text;
  $('log').appendChild(d);
  $('log').scrollTop = $('log').scrollHeight;
  return d;
}

// The flow's view of the chat: one chip per detail (filled, still needed, optional), then what that
// leaves offered. Clicking a chip sets or clears the detail by hand, with no model call.
function renderTryState() {
  const slots = $('slots'); slots.innerHTML = '';
  const offer = $('offer'); offer.innerHTML = '';
  if (!tryState) return;
  for (const s of tryState.slots) {
    const c = document.createElement('span');
    c.className = 'slot ' + (s.value != null ? 'have' : s.required ? 'need' : '');
    c.textContent = s.value != null ? `${s.role} = ${s.value}` : s.role + (s.required ? ' · needed' : '');
    c.title = `fact key ${s.slot} — click to set or clear it by hand`;
    c.onclick = () => setSlot(s);
    slots.appendChild(c);
  }
  if (!tryState.slots.length) slots.innerHTML = tryState.on === null
    ? '<span class="muted" style="font-size:12px">no flow is on: the general bot answers</span>'
    : '<span class="muted" style="font-size:12px">this flow collects no details</span>';
  const line = (label, text) => {
    const d = document.createElement('div');
    d.appendChild(document.createTextNode(label + ' '));
    const b = document.createElement('b'); b.textContent = text; d.appendChild(b);
    offer.appendChild(d);
  };
  if ('on' in tryState) line('flow on now:', tryState.on || 'none (the general bot)');
  line('tools offered now:', tryState.offered.join(', ') || 'none from the flow');
  const off = tryState.actions.filter(a => !a.in_sample_shop).map(a => a.component);
  if (off.length) line('not in the sample shop:', off.join(', '));
}

let tryTimer = null;
function scheduleTryState() { clearTimeout(tryTimer); tryTimer = setTimeout(refreshTryState, 300); }

async function refreshTryState(set) {
  if (!chatOpen || !flow) return;
  const body = { chat: chatId, flow };
  if (set) body.set = set;
  const { status, body: out } = await api('/api/try/state', { method: 'POST', body: JSON.stringify(body) });
  if (status !== 200) {
    tryState = null; renderTryState();
    $('offer').textContent = failure(status, out, 'reading the chat').errors.join(' · ');
  } else {
    tryState = out; renderTryState();
  }
  drawGraph();
}

function setSlot(s) {
  const v = prompt(`${s.role} (fact key ${s.slot}). Empty clears it.`, s.value || '');
  if (v === null) return;
  refreshTryState({ key: s.slot, value: v.trim() || null });
}

function stepList(steps) {
  const ul = document.createElement('ul');
  for (const s of steps) {
    const li = document.createElement('li');
    li.className = 'k-' + s.kind;
    const b = document.createElement('b'); b.textContent = s.kind;
    li.appendChild(b);
    li.appendChild(document.createTextNode(' ' + s.text));
    ul.appendChild(li);
  }
  return ul;
}

// What one turn did: the state the engine started from (that is what it used), what it did, and what
// changed for the next turn. A detail remembered mid-turn counts only from the next turn.
function turnDetails(out) {
  const d = document.createElement('details');
  const sum = document.createElement('summary');
  // Matched by role, not position: a turn that switches flow starts and ends with different slot lists.
  const before = new Map(out.before.slots.map(s => [s.role, s.value]));
  const learned = out.after.slots.filter(s => s.value != null && before.get(s.role) !== s.value)
    .map(s => s.role);
  const calls = out.steps.filter(s => s.kind === 'called').map(s => s.text.split(' ')[0]);
  sum.textContent = `turn ${out.turn}` + (learned.length ? ` · learned ${learned.join(', ')}` : '')
    + (calls.length ? ` · ran ${calls.join(', ')}` : ' · ran nothing')
    + (out.flow ? ` · flow: ${out.flow.on || 'general'}` : '')
    + (out.decisions || []).filter(x => x.why === 'handed_off').map(x => ` · handed off to ${x.on || 'the rest node'}`).join('')
    + (out.flow && out.flow.resumed ? ' · resumed' : out.flow && out.flow.why === 'interrupted' ? ' · interrupted' : '')
    + (out.paused ? ` · ${out.paused.flow} ${pauseText(out.paused)}` : '');
  d.appendChild(sum);
  const p = (text) => { const e = document.createElement('div'); e.textContent = text; d.appendChild(e); };
  p('offered at the start: ' + (out.before.offered.join(', ') || 'none from the flow'));
  if (out.before.note) p('guidance the engine added: ' + out.before.note);
  // Bookkeeping (model-call manifests, reply policy, drafts, sources) is counted, not listed.
  const shown = out.steps.filter(s => s.kind !== 'other');
  d.appendChild(stepList(shown));
  if (shown.length < out.steps.length) p(`+ ${out.steps.length - shown.length} bookkeeping events`);
  p('offered next turn: ' + (out.after.offered.join(', ') || 'none from the flow'));
  return d;
}

async function sendChat(ev) {
  ev.preventDefault();
  const text = $('chatin').value.trim();
  if (!text || chatBusy || !flow) return;
  $('chatin').value = '';
  await postTurn(text);
}

// The elements under the latest reply that carried any, drawn as the web chat draws them
// (`examples/web-chat.html`): every label through textContent or value, never as markup. A later
// reply with elements greys these out; the server reads an answer to them as text.
let liveElements = [];
const ELEMENT_INPUTS = { text: 'text', email: 'email', date: 'date', number: 'number' };
function spentElement(box) {
  box.querySelectorAll('button, input, select').forEach(c => { c.disabled = true; });
}
function drawElements(elements) {
  if (!Array.isArray(elements) || !elements.length) return;
  liveElements.forEach(spentElement);
  liveElements = [];
  for (const element of elements) {
    const box = element.kind === 'form' ? drawFormElement(element) : drawChoicesElement(element);
    if (!box) continue;
    $('log').appendChild(box);
    liveElements.push(box);
  }
}
function answerElement(text, answer, box) {
  if (chatBusy || !flow) return;
  spentElement(box);
  postTurn(text, answer);
}
// Buttons up to three options, a list past that.
function drawChoicesElement(element) {
  if (!Array.isArray(element.options)) return null;
  const box = document.createElement('div');
  box.className = 'el-choices' + (element.options.length > 3 ? ' list' : '');
  for (const option of element.options) {
    const b = document.createElement('button');
    b.type = 'button';
    b.textContent = option.label;
    b.onclick = () => answerElement(option.label, { element: element.id, choice: option.id }, box);
    box.appendChild(b);
  }
  return box;
}
function drawFormElement(element) {
  if (!Array.isArray(element.fields)) return null;
  const form = document.createElement('form');
  form.className = 'el-form';
  const controls = [];
  for (const field of element.fields) {
    const label = document.createElement('label');
    const name = document.createElement('span');
    name.textContent = field.label;
    let control;
    if (field.input === 'choice' && Array.isArray(field.options)) {
      control = document.createElement('select');
      control.appendChild(new Option('', ''));
      for (const o of field.options) control.appendChild(new Option(o.label, o.id));
    } else {
      control = document.createElement('input');
      control.type = ELEMENT_INPUTS[field.input] || 'text';
      if (control.type === 'number') control.step = 'any';
    }
    label.appendChild(name); label.appendChild(control);
    form.appendChild(label);
    controls.push({ field, control });
  }
  const send = document.createElement('button');
  send.type = 'submit';
  send.textContent = 'send';
  form.appendChild(send);
  form.onsubmit = ev => {
    ev.preventDefault();
    // Only what was filled in; the engine asks again for the rest.
    const values = {};
    const said = [];
    for (const { field, control } of controls) {
      const value = control.value.trim();
      if (!value) continue;
      values[field.name] = value;
      const shown = control.tagName === 'SELECT' ? control.selectedOptions[0].textContent : value;
      said.push(field.label + ': ' + shown);
    }
    if (!said.length) return;
    answerElement(said.join(', '), { element: element.id, values }, form);
  };
  return form;
}

// One turn: typed text, or the readable form of a press or a form with its `answer`.
async function postTurn(text, answer) {
  chatBusy = true; $('chatsend').disabled = true;
  chatLine('user', text);
  const wait = chatLine('sys', 'the model is answering…');
  const req = { chat: chatId, flow, text };
  if (answer) req.answer = answer;
  const { status, body } = await api('/api/try/turn',
    { method: 'POST', body: JSON.stringify(req) });
  wait.remove();
  chatBusy = false; $('chatsend').disabled = false;
  if (status !== 200) {
    chatLine('sys e', failure(status, body, 'the turn').errors.join(' · '));
    return;
  }
  $('chatmodel').textContent = body.model;
  chatLine('bot', body.reply);
  drawElements(body.elements);
  $('log').appendChild(turnDetails(body));
  $('log').scrollTop = $('log').scrollHeight;
  mapTurns.push({ text, out: body }); mapTurnIx = mapTurns.length - 1;
  tryState = body.after; renderTryState(); drawGraph();
  if (!$('shopdata').hidden) loadShop();
  $('chatin').focus();
}

async function resetChat() {
  await api('/api/try/reset', { method: 'POST', body: JSON.stringify({ chat: chatId }) });
  chatId = newChatId();
  sessionStorage.setItem(CHAT_KEY, chatId);
  $('log').innerHTML = '';
  liveElements = [];
  mapTurns = []; mapTurnIx = -1;
  chatLine('sys', 'new chat: nothing remembered, the sample shop restocked');
  refreshTryState();
  if (!$('shopdata').hidden) loadShop();
}

async function seedSamples() {
  const { status, body } = await api('/api/try/seed', { method: 'POST', body: '{}' });
  if (status !== 200) { report(failure(status, body, 'loading the sample flows')); return; }
  // A flow already there is kept as it is, so an older sample returns keeps having no edges.
  const kept = body.kept.length
    ? ` · kept as they were: ${body.kept.join(', ')} (to get a newer sample, delete its folder and load again)`
    : '';
  const rest = BOT && body.written.includes('triage')
    ? ' · to rest on triage, pick it as the rest flow under the list'
    : '';
  report({ errors: [], warnings: [] }, (body.written.length
    ? `added ${body.written.join(', ')} — open one from the list`
    : 'nothing added') + kept + rest);
  boot();
}

function toggleShop() {
  $('shopdata').hidden = !$('shopdata').hidden;
  if (!$('shopdata').hidden) loadShop();
}

async function loadShop() {
  const { status, body } = await api('/api/try/shop', { method: 'POST', body: JSON.stringify({ chat: chatId }) });
  const box = $('shopdata'); box.innerHTML = '';
  if (status !== 200) { box.textContent = failure(status, body, 'the sample shop').errors[0]; return; }
  const table = (rows) => {
    const t = document.createElement('table');
    for (const r of rows) {
      const tr = document.createElement('tr');
      for (const c of r) { const td = document.createElement('td'); td.textContent = c; tr.appendChild(td); }
      t.appendChild(tr);
    }
    box.appendChild(t);
  };
  const head = document.createElement('div'); head.textContent = body.shop; box.appendChild(head);
  table(body.customers.map(c => [c.name, c.email]));
  table(body.orders.map(o => [o.number, o.email.split('@')[0], o.state.replace('_', ' ')]));
}

{
  // Whose flows these are, under the page's heading.
  const who = document.createElement('div');
  who.className = 'muted';
  who.style.cssText = 'margin: -4px 0 8px; font-size: 13px';
  who.textContent = BOT ? BOT + ' · its own flows (bots/' + BOT + '/flows/)' : 'shared library (flows/)';
  document.querySelector('#left h1').after(who);
}
boot();
