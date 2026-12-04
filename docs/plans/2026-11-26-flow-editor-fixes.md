# Flow editor: state and handoff (26 Nov 2026)

Written for a session that has seen none of this work. Current state first.

## 1. Where things are

- **Merged into main on 2 Dec 2026** together with the test chat (branch `flow-test-chat`, which contains this branch).

- **Done and committed (`6e68681`):** bugs 1–4 and items 5, 6, 7a, 7b, 8a–8c, 9, 11 and 12 (section 3). Four files changed,
  +221/−84: `app/src/admin/flows.html`, `README.md`, `config.example.toml`, `docs/flows-gate.sh`.
  No `.rs` file changed.
- **Third pass, committed on 30 Nov (`efcd38c`) and then superseded:** the rest of item 10 made the gate general as
  `docs/gate.sh`. The same day `main` replaced every per-branch gate with `node scripts/verify.mjs` (the architecture
  cleanup), so the merge of `main` into this branch (`c9a39fc`) and the commit after it remove `docs/gate.sh`, and
  `docs/flows-spec.md` says so. The check for this branch is now `node scripts/verify.mjs`.
- **Still open:** the smaller things listed under "Not fixed" in section 3.
- **Decided by the user on 26 Nov 2026:** 8d stays as it is. Node positions live only in the browser; nothing to build.
- **Branch:** `flow-editor-fixes`, cut from `main` at `cbdc0ae` ("Merge flows into main"). One commit on it, `6e68681`, plus the one that records this.
- **Worktree:** `C:\Users\Acemagic\ns_engine_rust_v2-flow-editor-fixes`. This file is in that worktree too, committed with the rest.
- **Build folder:** `C:\Users\Acemagic\cargo-targets\flow-editor-fixes`. It belongs to this worktree; delete both together.
- **Not merged, not pushed.** The main checkout (`C:\Users\Acemagic\ns_engine_rust_v2`) has none of this.
- **Waiting on the user:** whether to merge into `main` (section 5).
- `docs/plans/README.md` has no row for this file in this worktree on purpose: the live index is in the main
  checkout with other sessions' uncommitted edits, and the session that asked for this handoff adds the pointer there.

## 2. What the editor is and where it lives

The flow editor is one self-contained page for editing flows: a canvas of actions, a tree on the left, an inspector
on the right, with Validate and Save. A flow is a JSON document that narrows which tools a company's model is
offered and names the details it must collect (`docs/flows-spec.md`). It came from the old flow engine ("v1") and
was brought into v2 on branch `flows`, merged into `main` at `cbdc0ae`.

| What | Where |
|---|---|
| The page | `app/src/admin/flows.html`, compiled into the binary (`app/src/admin/mod.rs:66`), served at `GET /flows` (`mod.rs:175`) |
| The endpoints | `app/src/admin/flows.rs`: `route` (line 10), `get_flow` (72), `save_flow` (97), `delete_version` (160), `check_flow` (220) |
| Flow files | `app/src/flowlib.rs`: `flows/<id>/<version>.json` under the folder `ns-app admin` is started in; a save is always a new version file |
| Link from the settings page | `app/src/admin/page.html:80` ("Flows ↗"). A separate page, not a tab |
| Which flow a company runs | `[library] flow = "<id>"`; the settings page field "Flow" (`app/src/admin/schema.rs:349`). Restart `ns-app` to pick up a save |
| Tests | Rust only: `app/src/admin/flows.rs` from line 332, `flowlib.rs`, `tenant.rs`, and `the_flow_editor_is_served_without_the_token` (`mod.rs:972`). **Nothing tests the page's JavaScript** |
| The v1 original | `C:\Users\Acemagic\repos\ns_engine_rust\crates\engine-daemon\src\server\admin_ui.html`. v2's page was that file with about 50 lines changed |

Seven endpoints, all but the page need `Authorization: Bearer <token>`: `GET /api/flows`, `GET /api/flows/<id>`
(`?version=N`), `GET /api/flows/<id>/versions`, `POST /api/flows/<id>`, `DELETE /api/flows/<id>/versions/<N>`,
`POST /api/validate-flow`, and the page itself. The table of bodies and errors is in `docs/flows-spec.md`.

## 3. What was found

Line numbers in the two "second pass" tables are for `app/src/admin/flows.html` **in this worktree** as it is now.
The numbers in the first table (bugs 1–4) are from before the second pass and have moved by about 50 lines;
find the functions by name.

### Fixed on this branch: first pass

| # | Problem | Fix | Lines |
|---|---|---|---|
| 1 | A refused save could fail silently: the page only showed `{errors, warnings}`, and the server answers a bad name or a server error with `{error}`. Seen with a new flow named `demo flow`: 400 from the server, nothing on the page. A failed load was silent too | New `failure()` turns either shape into something `report()` shows; used by save, load, validate and version delete. `api()` reports a server that does not answer. "+ flow" refuses a bad name before creating anything. `open()` changes no state until both its requests succeed | `failure` 270; `api` 261–265; `open` 308–328; `newFlow` 330–338; delete 372; `runValidate` 1616; `save` 1632 |
| 2 | Unsaved edits were dropped without a question on switching flow, loading another version, "+ flow", deleting a version, "← Settings", reload or closing the tab | `savedDoc`, `unsaved()` and `okToDiscard()`; the click handlers ask first; the delete question adds a sentence when there are unsaved edits; a `beforeunload` handler covers leaving the page | 276–287; 301; 331; 360; 367–369 |
| 3 | Text from the flow file was put on the page as HTML: a template whose text was `<i id="inj">x</i> hi` created a real element in the tree. The page holds the admin token | The flow list, tree rows and canvas nodes are built with `textContent`. No remaining `innerHTML` takes data from a flow | `boot` 297–300; `treeItem` 407–417; `nodeDiv` 1383–1393 |
| 4 | The action form offered write scope `global`, which v2 refuses ("unknown variant `global`") | Removed from the list | 748 |

How "unsaved" is decided: the flow is compared with its state at load, save or creation, ignoring `version`
(Save sets it). Changing only the order of keys counts as an edit, so renaming a role and renaming it back still asks.

### Fixed on this branch: second pass, same day

| # | Problem | What was done | Where |
|---|---|---|---|
| 5 | v1 wording, and controls for things v2 does not run, said only in a save's warnings | **Decision taken without the user (reversible): the controls stay and are marked; nothing is hidden**, so a v1 flow file stays fully editable. The tree groups "templates", "fast path" and "reply" carry "not run by v2"; the inspector shows "Stored, not run by v2 yet — …" for a template, a fast-path rule, the reply and the follow-up timer; in an action the same line separates component and guard (run) from reads, writes, write scope and args (not run); the reply node says so when anything but "model-generated" is chosen; `intent_is` reads "never holds in v2". Wording follows `docs/flows-spec.md`: "memory", "a detail the flow collects", "the fact key it is remembered under", "a tool the company has". "classifier" and "registered in the server" no longer appear on the page | `NOT_RUN` 308; `treeGroup` 444; `resolveSel`; `renderInspector`; `buildActionForm` 712; `drawGraph` |
| 6 | At 800px the left panel covered the flow's name and the zoom bar overlapped the left panel's foot | The top bar is centred in the space right of the left panel and its name and version pills shrink first. Up to 920px the zoom bar sits at the foot of the canvas beside the left panel and the inspector ends above it. Messages are centred in the same space; from 1100px, with the inspector open, they stay in the gap between the panels and no longer cover the inspector's title | `#topbar` 64; `#report` 79, 84; `#zoomhud` 181, 187 |
| 7a | Heading order h4, h2, h1, h3 | The blocks are in heading order in the file (left panel, top bar, canvas, inspector; all are `position: fixed`, so nothing moves on screen) and node titles are h3: h1 "Flows", h2 the flow's name, h3 nodes and inspector | body; `nodeDiv` 1442 |
| 7b | Text close to its container's edge | Version pills and UI/JSON toggle 3px/9px; dashed adders and tree rows 4px/8px; chips 3px/9px (same defect, not on the original list) | CSS |
| 8a | The fixed nodes read "when roles arrive here", "when template: booked" | `nodeDiv` shows the grey line as given; only an action's guard gets "when". The memory node reads "remembered facts fill the roles" | `drawGraph`; `nodeDiv` 1442 |
| 8b | A new, unsaved flow left the old one highlighted in the list | The list is redrawn and shows the new flow as "‹id› not saved" | `boot` 339; `newFlow` 383 |
| 8c | No token: "Not authorised" plus an unhandled error | `api()` returns the 401 like any other refusal; nothing is thrown | `api` 285 |
| 9 | README and `config.example.toml` silent about flows | A paragraph under "Setting it up" in `README.md`; a comment and `# flow = "booking"` under `[library]` in `config.example.toml` | both files |
| 10 (half) | Four stray lines of tool-call markup at the end of `docs/flows-gate.sh` | Removed. The script still ends `exit $fail`; `bash -n` passes | `docs/flows-gate.sh` |
| 11 | A refused name shown percent-encoded (`"bad%20id"`) | Fixed **in the page, not the server**: `save()` checks the name with the same rule as "+ flow" before any request, so the page shows `"bad id"`. `flows.rs` is unchanged: a direct API caller still gets the name as it was in the address | `usableName` 300; `save` 1691 |
| 12 | Labels of several lines between the same two nodes drawn on top of each other | Stacked 13px apart | `drawEdges` 1590 |

### Fixed on this branch: third pass, same day (not committed)

Item 10, the rest. The user chose "make it general" over deleting the script.

- `docs/flows-gate.sh` is renamed `docs/gate.sh`. Same three checks (fmt, clippy, tests), same arguments.
- Base commit: `git merge-base HEAD main`, where it was the fixed `ab2c3c6`. `GATE_BASE=<commit>` overrides it.
- Build folder: `target` in the main checkout, `cargo-targets/<name>` beside it for a worktree `<main>-<name>`, where
  it was the fixed `cargo-targets/flows`. `GATE_TARGET_DIR=<path>` overrides it.
- New: a format check that could not read a file ("os error 206") fails the gate; before, it looked clean.
- New: with no arguments the script prints its usage and exits 2.
- `docs/flows-spec.md` lines 91–92 name the new script.

Checked on 26 Nov 2026 in this worktree, build folder `cargo-targets/flow-editor-fixes`:

| Run | Result |
|---|---|
| `bash docs/gate.sh "-p ns-app"` | PASS. No `.rs` file changed; 236 + 4 + 3 tests pass |
| `GATE_BASE=ab2c3c6 bash docs/gate.sh "-p ns-core -p ns-engine -p ns-app"` | PASS. Judges the 19 `.rs` files of the flows work, as the old script did |
| `GATE_BASE=578ab57 bash docs/gate.sh "-p ns-core -p ns-components-std"` | FAIL, as it must: 10 unformatted files and the clippy warning in `crates/core/src/event.rs` are then in scope |

Not run: the script from the main checkout or from another worktree. For those, only the base commit and build
folder it picks were checked (main: `target`; datastore: `cargo-targets/datastore`; prompt-cache: `cargo-targets/prompt-cache`).

### Not fixed

| # | Problem | Where |
|---|---|---|
| 8d | Node positions are kept only in the browser's `localStorage`, per flow id, not with the flow. Kept that way by the user's decision of 26 Nov 2026: closed, nothing to fix | `layoutKey` 1301 |
| 13 | Seen in the second pass: a long label (`memory.conversation.trip_destination`) is wider than the gap between two close nodes and runs under them. Stacking (12) did not change that | `drawEdges` 1590 |
| 14 | Seen in the second pass: a new action is placed at a fixed spot and can land under the reply node (trip_test, first action) until "auto-layout" is pressed | `addAction` 1635 |
| 15 | Seen in the second pass: "+ flow" with the name of an existing flow opens a blank flow under that name; Save is then refused once (409) and a second Save stores the blank flow as the next version | `newFlow` 383 |
| 16 | Below 1100px a message still lies over the top of the inspector, as it did before; at 800px the canvas nodes sit under the inspector until the canvas is dragged | `#report` 79; `fitView` 1016 |

Not a defect, but worth knowing: the page asks with the browser's own `prompt()` and `confirm()` boxes throughout.

### Uncommitted work elsewhere (not mine, not touched)

- Main checkout: `docs/plans/README.md` modified, three untracked plan files, `MERGE_INSTRUCTIONS.txt` untracked. Nothing in the editor.
- v1 repo `C:\Users\Acemagic\repos\ns_engine_rust` (`main`): `admin_ui.html` +4 lines (the `[hidden]` fix, already
  carried into v2), the user's own `nlu.rs` and `llm_boundary.rs`, untracked `.claude/` and `flows/trip_test.json`.
  **Do not touch `nlu.rs` or `llm_boundary.rs`.**
- The `flows` worktree is clean and fully merged into `main`.

## 4. What is verified, and how

### After the second pass (this worktree, as it is now)

```
cargo test -p ns-app --target-dir C:/Users/Acemagic/cargo-targets/flow-editor-fixes -j 8
test result: ok. 236 passed; 0 failed; 1 ignored   (unit tests)
test result: ok. 4 passed; 0 failed                (tests\e2e.rs)
test result: ok. 3 passed; 0 failed                (tests\tool_schemas.rs)
```

Browser re-check with `flow-editor-verify-2.mjs`, 19 of 19 passed, no page errors, the served page
byte-identical to the edited file. Same method as the first pass (headless Edge, real clicks, typed text):

```
PASS  8c without the token the page says so and throws nothing
PASS  5 what v2 does not run is marked in the tree and the inspector, and the v1 words are gone
PASS  8a the two fixed nodes are described, not given a "when"
PASS  12 the labels of a template with three placeholders do not sit on each other
PASS  7a headings run h1, h2, h3 in document order with no level skipped
PASS  7b the four tight controls have at least 3px above and below and 8px at the sides
PASS  0 basics: open, select, edit, Apply, Save, Apply after save, undo
PASS  3 text from the flow is shown as text
PASS  5 in an action, component and guard are above the mark; reads, writes and args below it
PASS  4 write scope offers only what v2 accepts
PASS  2a with unsaved edits, every way out asks first and "no" keeps the edits
PASS  2b "yes" drops the edits; with nothing unsaved there is no question
PASS  1a a refused name is said, in the page and from the server
PASS  11 the refused name is shown as it was typed
PASS  8b a new flow that is not saved yet is the one marked in the list
PASS  1b a new flow with an action saves
PASS  6 at 1280px and at 800px no panel covers another, and the name, Validate, Save and undo can be clicked
PASS  6 at 1280px a message on screen does not cover the inspector's title or its UI/JSON switch
PASS  1c Save with the server stopped says so and keeps the edit
```

- **One expectation of the first script was changed on purpose.** Its step 3 named the node title's tag
  (`h4: <b id="inj2">act</b>`), and 7a makes that tag h3. The first script, run unchanged against the new page,
  gives 7 of 8: step 3 fails on that string alone (it got `h3: <b id="inj2">act</b>`). `flow-editor-verify.mjs`
  itself is untouched; the changed line is in `flow-editor-verify-2.mjs`.
- Step 1a's name says "from the server", but since item 11 the page refuses the name before the request. The
  step still passes because it only reads the message.
- The design hook (impeccable) scanned `flows.html` after the last edit and reported no deterministic
  findings. Whether its two earlier findings (7a, 7b) were what it measured is not known beyond that.
- Not looked at by eye or script in this pass: every reworded prompt box, the right-click menus, drag-to-connect.

### After the first pass (bugs 1–4 only)

```
cargo test -p ns-app --target-dir C:/Users/Acemagic/cargo-targets/flow-editor-fixes -j 8
test result: ok. 236 passed; 0 failed; 1 ignored   (unit tests)
test result: ok. 4 passed; 0 failed                (tests\e2e.rs)
test result: ok. 3 passed; 0 failed                (tests\tool_schemas.rs)
```

Browser re-check, 8 of 8 passed, no page errors. The rebuilt binary served a page byte-identical to the edited file.
The check ran in headless Edge with real mouse clicks and typed text, against a scratch folder holding the two
fixture flows (`crates/core/tests/fixtures/flows/`):

```
PASS  0 basics: open, select, edit, Apply, Save, Apply after save, undo
PASS  3 text from the flow is shown as text
PASS  4 write scope offers only what v2 accepts
PASS  2a with unsaved edits, every way out asks first and "no" keeps the edits
PASS  2b "yes" drops the edits; with nothing unsaved there is no question
PASS  1a a refused name is said, in the page and from the server
PASS  1b a new flow with an action saves
PASS  1c Save with the server stopped says so and keeps the edit
```

What 2a covered: switching flow, loading another version, "+ flow", deleting a version, and clicking "← Settings".

### Before the fix (main's build, `cbdc0ae`)

- All seven endpoints with `curl`: every status and body matched `docs/flows-spec.md`, including 401 without the
  token, 409 without a version bump, 409 on deleting the last version, 400 on a bad name.
- The page at 1280×800 and 800×700: load, open, select, edit in the form, JSON mode and Apply, Validate, Save,
  Apply after a save, undo, delete a version, new flow. This is where bugs 1–4 and items 5–8 were seen.
- `cargo test -p ns-app … flow`: 30 passed.

### Not run or not checked

- No automated test covers any of the fixes. The browser scripts are the only check, and they are not in the repo.
- `cargo clippy` and `cargo fmt` (no `.rs` file changed), and the tests of any crate other than `ns-app`.
- Drag-to-connect between nodes, the right-click menus, keyboard shortcuts (Ctrl+S, Ctrl+Z, copy and paste).
- Reload and closing the tab with unsaved edits. Only the "← Settings" link was driven; the same handler serves all three.
- A real Chrome: the Claude in Chrome extension was not connected, so everything ran in headless Edge.
- A company actually running a saved flow in a conversation. Only the editor and its endpoints were exercised.
- The v1 editor: not started (its daemon was not running and it needs Postgres and `.env.local`).

## 5. What is left, in order, and what the user decides

1. **Commit**: done on 26 Nov 2026 at the user's word, `6e68681` on `flow-editor-fixes`, this file included.
2. **Merge `flow-editor-fixes` into `main`.** Not asked yet. The branch starts at `main`'s tip (`cbdc0ae`), so while
   `main` has not moved the merge is a fast-forward. At the start of the second pass the main checkout had
   uncommitted edits in `docs/plans/` and an untracked `MERGE_INSTRUCTIONS.txt` only, none in these four files.
3. **Confirm or reverse the item 5 decision**: the controls v2 does not run were kept and marked, not hidden.
   Hiding them instead is a change in `renderTree`, `buildForm` and `drawGraph`.
4. **Items 13–16** (section 3), all small and all in `flows.html`.
5. **Item 10, the rest**: committed and then replaced by `node scripts/verify.mjs` (section 1).

Other decisions for the user:
- Whether the page's JavaScript gets an automated test. Today the repo has none, so the fixes can regress unseen.
  Bringing the browser script into the repo would add a file and need Edge on the machine.
- Item 8d is decided (26 Nov 2026): node positions stay in the browser only and are not saved with the flow.
- The v1 repo's uncommitted `[hidden]` line in `admin_ui.html`: commit it there or drop it. v2 already has it.

## 6. Running and checking it from a cold start

**Build.** At most two cargo builds at once on this PC, each with `-j 8` and its own `--target-dir`:

```
cargo test -p ns-app --target-dir C:/Users/Acemagic/cargo-targets/flow-editor-fixes -j 8
```

This also builds `C:\Users\Acemagic\cargo-targets\flow-editor-fixes\debug\ns-app.exe`.

**Run.** Start it from a scratch folder, never from the repo: `ns-app admin` treats the folder it is started in as
the config root, writes `flows/` there, and appends `.env` to that folder's `.gitignore` if it has one
(`app/src/main.rs:66–73`). In PowerShell, from the worktree:

```powershell
$s = "$env:TEMP\flow-editor-scratch"
New-Item -ItemType Directory -Force "$s\flows\hello", "$s\flows\trip_test"
Copy-Item crates\core\tests\fixtures\flows\hello.json     "$s\flows\hello\1.json"
Copy-Item crates\core\tests\fixtures\flows\trip_test.json "$s\flows\trip_test\1.json"
Set-Location $s
& C:\Users\Acemagic\cargo-targets\flow-editor-fixes\debug\ns-app.exe admin 127.0.0.1:7792
```

It prints `Settings: http://127.0.0.1:7792/#token=<token>`. The token is new on every run. Open that link and
click "Flows ↗", or open `http://127.0.0.1:7792/flows#token=<token>` directly.

**Check by hand.** Open `trip_test`, pick "roles → slots", change a value, switch to JSON, Apply, Save. Then:
edit something and click `hello` (it should ask); "+ flow" with the name `demo flow` (red bar, nothing created);
add an action and look at "write scope" (four choices, no `global`).

**Check by script.** The two scripts are outside the repo, in the shared notes folder of the sessions that did this
work: `C:\Users\Acemagic\AppData\Local\Claude-Data\claude_pzs8sxrjxfjjc\side-session-notes\local_18821bd1-eb3b-4ad3-bad8-f721dcb45288\`
(`flow-editor-verify-2.mjs` is the current 19-step re-check; `flow-editor-verify.mjs` is the first pass's 8 steps,
kept as it was; `flow-editor-drive.mjs` is the first, wider pass with the 800px measurements). They need Node 22 or
newer and Edge, and no packages.

```
node flow-editor-verify-2.mjs http://127.0.0.1:7792 <token> <scratch folder> <pid of ns-app.exe>
```

The scratch folder must hold exactly the two fixture flows at version 1, as set up above. The last step stops the
server (that is what the pid is for), so start it again before another run, and reset the scratch folder: the
script saves `trip_test` v2 and a flow named `demo`, and keeps its Edge profile in `<scratch folder>\profile`.

**Traps hit.**
- A running `ns-app.exe` locks its own file. `cargo test` into the same build folder then fails with
  "failed to remove file …\ns-app.exe". Stop the server before building.
- That failure was easy to miss: with the output piped through `grep`, the shell reported exit code 0. Read cargo's
  own exit code (`${PIPESTATUS[0]}` in Git Bash).
- The page's `prompt()` and `confirm()` boxes freeze a browser driven by an extension. The scripts answer them
  over the DevTools protocol instead.
- The inspector's UI/JSON switch stays where it was left when another item is selected. A script that expects the
  form must click "UI" first.
- A tab opened without `#token=` shows "Not authorised"; the token is kept per tab, so a new tab needs the link again.
- The check for this branch is `node scripts/verify.mjs` (since 30 Nov). Stop the server first.
- `cargo fmt --all` is known to fail on this PC (path too long); `verify.mjs` formats-checks per package.

## 7. Test chat (branch `flow-test-chat`, 1 Dec 2026)

**State:** built and committed on `flow-test-chat` (cut from `flow-editor-fixes` at `6c171b2`), worktree
`C:\Users\Acemagic\ns_engine_rust_v2-flow-test-chat`, build folder `C:\Users\Acemagic\cargo-targets\flow-test-chat`.
Not merged, not pushed. The owner approved the plan on 1 Dec 2026 ("yes build it").

**What it is.** A "Test chat" button in the editor's top bar opens a panel where the inspector sits. The operator types
as a customer; each message runs one real engine turn on the model `config.toml` names for the emitter, with the
flow as it is in the editor (saved or not). The panel shows each detail (role) as filled, needed or optional; the
tools the flow offers now; and per turn what was offered at the start, the engine's guidance line, what the model
proposed, called and got back, and what is offered next turn. While the chat is open the map colours action nodes
whose gate holds and fades the rest, and the memory node lists what it holds. A detail can be set or cleared by
hand (click its chip), with no model call.

| Where | What |
|---|---|
| `crates/components-std/src/sample_shop.rs` | `SampleShop` (new public type, approved): a made-up coffee shop "Zrnko", 4 customers on `@example.com`, 6 orders, tools `find_customer`, `order_status` (pure), `request_return` (irreversible, changes only that shop's in-memory copy). No socket, no file |
| `app/src/admin/try_chat.rs` | `POST /api/try/turn`, `/state`, `/reset`, `/shop`, `/seed`, behind the token. Each chat: its own `InMemoryStore` and `SampleShop`; the sample tools are the only tools, so the configured tools (and the shop key in `.env`) are never built |
| `app/src/admin/sample_flows/*.json` | `order_status` and `returns`, written by "load sample flows" only where no flow of that name exists |
| `app/src/admin/flows.html` | the panel, the map colouring, the edit-to-chat refresh |

**Checked.** `node scripts/verify.mjs` passed. 7 tests in `sample_shop`, 11 in `try_chat`. Browser check
`test-chat-check.mjs` (shared notes folder of session `local_16a4d1d2…`): 10 of 10 with one live turn on
`openrouter/free`, then 9 of 9 without it after the last page edit.

**Found by the first live turn (not fixed, engine behaviour):** "Hi, where is my order ZR-1002?" with the email set.
The model remembered `order.number`, but `order_status` was not offered in that turn because the flow's view is
read once at the start of a turn (`crates/engine/src/turn/run.rs:172`, the `shortcut:` there). So it answered "I
don't have access to the status". The customer has to write again before the lookup can run. Fixing it means
recomputing the offer after a `remember_fact` inside the turn: an engine change, for the owner to decide.

**Lane map (approved by the owner on 1 Dec 2026, "yes, build the map"; same branch).** The default view is now three
lanes the page lays out itself: details to collect → gates (each action's guard) → tools offered. Lines join a detail
to every gate that names it (dashed for `role_missing`) and a gate to its tool. Click a box to trace it: a detail
lights everything it opens, a tool everything it needs, a gate both sides; the bar under the lanes says it in words,
including "an orphan detail" for one nothing uses. Double-click opens the box in the inspector. With the test chat
open, filled details, holding gates and offered tools turn green and the rest fade. The free canvas is still one click
away ("canvas view" on the left, remembered per browser) for the v1 parts and drag-to-connect. Items 13, 14 and 16
are canvas-only and do not occur in the lanes. Below 1100px an open inspector or chat lies over the last lane, as it
lies over the canvas. Checked by `test-chat-check.mjs` steps 11-14 (trace, orphan, canvas toggle, 800px).

**Left:** items 13-16 in the canvas view; merging `flow-editor-fixes` and this branch.

## 8. Company map (branch `company-map`, 2 Dec 2026; merged into main 3 Dec)

**Owner, 2 Dec:** "I don't understand what the flows are supposed to represent now, can you make it more visual? can
the storage and memory be nodes as well, inputs could be from chat, or other trigger, maybe the reminders etc..? and
it's nowhere shown how it behaves, also how do the flows connect to each other?" Shown a drawing and this proposal,
the owner answered: "keep the whole engine for only one company, I will probably rather run multiple instances, then
yes build the map". The one-company direction is recorded in `2026-11-30-architecture-cleanup.md` (log, 2 Dec). This
step builds the map where the whole flow set already runs today, the company's Flows tab, and moves no files.

**What it is.** A third view beside the lane map and the canvas, only in a company's editor (`?company=`), and the
view that tab opens on. The open flow stays the one the lane map, the canvas and the test chat work on.
- Inputs: "chat message", and a dashed "reminder" marked not built (`follow_up_ms` is stored; nothing wakes a
  conversation).
- The switch: Jev, the threshold the engine uses (`flow_min_confidence`, 0.70), whether a classifier is set
  (`OPENROUTER_API_KEY`), and that switching runs in the test chat only: `ns-app` starts a company with at most one
  running flow (flow-switching D4, D5).
- Modes: the general bot and every flow of the company. The open flow is shown as edited, and switched-off flows are
  greyed. Clicking a flow opens it in the lane map.
- Tools: every tool a flow names, each linked to the flows that offer it, with the gate in its tooltip. Tools no flow
  names hang off the general bot, and the test chat registers none today. A tool the sample shop does not have is
  marked.
- Memory: every fact key the flows name, marked "shared" when two or more flows use it. Hovering a key highlights
  its flows, and hovering a flow highlights its keys. This is how flows connect, besides the switch.
- Storage: the conversation log and the sample shop's data. There is no catalogue: the test chat does not resolve
  `[datastore]`.
- Live, with the test chat open, each turn lights up: the mode that is on, Jev's probability beside each mode, why
  it decided that (in the switch), the tools called, and the memory values after the turn. A turn stepper re-shows
  earlier turns of this chat.

**Server.** One read-only endpoint, `POST /api/try/setup` (token and `?company=` as for the other `/api/try/`
endpoints). It answers `{tools, min_confidence, classifier}`: the test chat's registered tools, the engine's
threshold, and whether a classifier is set. It gets one admin test. Nothing else on the server changes.

**Files:** `app/src/admin/flows.html`, `app/src/admin/try_chat.rs`. No new dependency, public type or engine change.

**Check:** the admin test; `node scripts/verify.mjs`; a headless Edge check (not committed) on a company with the two
sample flows. It checks that the map draws both flows, `customer.email` and `order.number` are marked shared, the
switch says "test chat only" and 0.70, clicking a flow opens its lanes, and a recorded turn response lights the
map. No model or classifier call is made.

**Built 2 Dec** on `company-map`:
- `/api/try/setup` with its admin test (`setup_names_the_chat_tools_the_threshold_and_the_classifier`).
- The map in `flows.html`: inputs, switch, modes, tools, memory and storage. Hovering marks shared keys, clicking a
  flow opens it in the lane map, and a stepper goes through the chat's turns.

Reviewed by a second agent (no XSS, field names match `try_chat.rs`). Five findings, all fixed:
1. With one running flow the engine asks Jev nothing and that flow is always on (`decide_flow` and `active_flow` in
   `crates/engine/src/turn/run.rs`). The map now says so, and shows the general bot as not reached, with dashed
   edges.
2. "offered by" names only running modes; a switched-off flow that names a tool is said apart.
3. The setup is read again on every load, and a failed read says "could not read" instead of claiming "no
   classifier".
4. A failed auto-open still draws the map, and a click goes to the lanes only once the flow opened.
5. Probabilities are read with `Object.hasOwn`, so a flow named `constructor` shows a number.

Checks:
- The headless Edge check (`cmap-check.mjs`, not committed): 22 of 22, including the one-flow and switched-off
  cases, the lit turn and 900px.
- `node scripts/verify.mjs`: all steps passed in 58s (1541 passed, 0 failed, 8 ignored).

Not checked: a live turn on a real model in the map. The lit turn in the check is a recorded `/api/try/turn` answer.

### 8a. The company map as a state machine (4 Dec 2026, on `claude/competent-keller-3fbade`)

Owner, 4 Dec: the flows "should be visualised more intuitively, maybe as the state machine … put them in a big
block, and also add an arrow that leads to the current state, and from the current state points to the jev, so its
visualised how he decides". A mock-up was shown and approved ("Build it").

- `drawCompanyMap` and `drawCompanyEdges` (`ui/flows.js`) and their styles (`ui/app.css`) are rewritten; nothing
  on the server changed, since `/api/try/turn` already returns the flow on before and after, Jev's probabilities,
  the decisions and the pause.
- **The bot is one dashed block of states**: the rest node first (outlined twice), then every flow, then a small
  `closing` state; the general bot is a state only when it is the rest node (with a rest flow, Jev's "general" means
  that flow). Each state keeps its description, its pause, its handoff lines and its detail chips, and gains
  "unlocks: <tools>" (the Tools column is gone; the rest node also lists the tools no flow names, a tool missing from
  the sample shop is a warning line, a tool run this turn a green line).
- **Jev is a diamond beside the block**, with its threshold, the shown turn's decision in words ("not asked this
  turn: …" when a press or a handoff decided), and the test-chat-only note.
- **Arrows**: the shown turn's message is a green pill just above the state it arrived in, with a short arrow into
  it; from that state a green arrow goes to Jev when Jev was asked, and Jev's answer fans back out in amber to every
  state it scored above 0, the width 1 + 5 × probability, the one it picked solid and labelled "0.81 · interrupted"
  where it lands. A decision Jev did not make (a Continue press, a handoff) is a green arrow from state to state
  labelled with its reason ("resumed"); "ended" goes through `closing` to the rest node. A flow's own handoffs are
  thin gray arrows, dashed when they cannot act; `closing` to the rest node is dashed. With no turn shown, a faint
  "a message" pill goes to Jev and Jev faintly to every state. Arrows pass behind the boxes.
- Checked in headless Chrome against `ns-app admin` with `acme` (four samples, `triage` at rest) and three live
  turns on `openai/gpt-5.6-luna` (return request: triage → Jev → returns 1.00 switched; "Where do I find my order
  number?": returns → Jev → order_status 0.81 interrupted, 0.19 back to returns; Continue: order_status → returns
  "resumed", Jev not asked), at 1400 px with the test chat closed and open (about 710 px for the map: one or two
  columns of states), stepping back through the turns. No console errors. Screenshots `sm-0` to `sm-9.png` in
  `target/ce4-live`, not committed. Not checked: a narrow window below 900 px, the canvas and lane views (not
  touched), a company with one flow (Jev drawn idle, no arrows; not run here).
