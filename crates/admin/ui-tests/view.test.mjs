// The page's places (crates/admin/src/ui/view.mjs), run by `node --test crates/admin/ui-tests/`
// from scripts/verify.mjs (page plan, Q6). The module is imported as the page is served it.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  parseRoute, routeHash, redirectOld, screenOf, editorAddress, placeOf, fieldPlace, ago, activeLabel,
  sharedDefault, usedByText,
} from "../src/ui/view.mjs";

test("parseRoute reads every place the page has", () => {
  assert.deepEqual(parseRoute("#/bots"), { place: "bots" });
  assert.deepEqual(parseRoute("#/bots/sales/settings"), { place: "bot", bot: "sales", part: "settings" });
  assert.deepEqual(parseRoute("#/bots/sales/flows"), { place: "bot", bot: "sales", part: "flows" });
  assert.deepEqual(parseRoute("#/bots/sales/conversations?active=30"),
    { place: "bot", bot: "sales", part: "conversations", query: { active: "30" } });
  assert.deepEqual(parseRoute("#/conversations?active=30&bot=&channel=whatsapp"),
    { place: "conversations", query: { active: "30", channel: "whatsapp" } });
  assert.deepEqual(parseRoute("#/customers?channel=web&q=42"),
    { place: "customers", query: { channel: "web", q: "42" } });
  assert.deepEqual(parseRoute("#/customer/whatsapp/420777123456"),
    { place: "customer", channel: "whatsapp", subject: "420777123456" });
  for (const part of ["settings", "keys", "library", "flows"]) {
    assert.deepEqual(parseRoute("#/shared/" + part), { place: "shared", part });
  }
});

test("parseRoute takes a bot alone as its settings, and Shared alone as its settings", () => {
  assert.deepEqual(parseRoute("#/bots/sales"), { place: "bot", bot: "sales", part: "settings" });
  assert.deepEqual(parseRoute("#/bots/sales/"), { place: "bot", bot: "sales", part: "settings" });
  assert.deepEqual(parseRoute("#/shared"), { place: "shared", part: "settings" });
});

test("parseRoute keeps a session id whole, slashes included, encoded or not", () => {
  const session = "sales/web/u1/c2";
  assert.deepEqual(parseRoute("#/conversation/" + encodeURIComponent(session)),
    { place: "conversation", session });
  assert.deepEqual(parseRoute("#/conversation/" + session), { place: "conversation", session });
});

test("parseRoute names no place for an address that is not one", () => {
  for (const hash of ["", "#", "#bot", "#token=abc", "#/nowhere", "#/bots/sales/edit",
    "#/bots/sales/flows/x", "#/shared/advanced", "#/conversation/", "#/customer/web",
    "#/bots/%E0%A4%A"]) {
    assert.equal(parseRoute(hash), null, hash);
  }
});

test("routeHash is read back by parseRoute as the same place", () => {
  for (const hash of ["#/bots", "#/bots/sales/settings", "#/bots/sales/flows",
    "#/bots/sales/conversations?active=30", "#/conversations?active=5&bot=sales",
    "#/customers?q=42", "#/conversation/sales%2Fweb%2Fu1", "#/customer/web/u1",
    "#/shared/keys"]) {
    assert.equal(routeHash(parseRoute(hash)), hash);
  }
  assert.equal(routeHash(null), "#/bots", "nothing named is home");
});

test("redirectOld sends the token link and the old Bot tab to the bots", () => {
  assert.equal(redirectOld("/", "", "#token=abc"), "/#/bots");
  assert.equal(redirectOld("/", "", "#bot"), "/#/bots");
  assert.equal(redirectOld("/", "", ""), "/#/bots");
});

test("redirectOld sends an old editor link to that bot's flows, or to Shared's without a bot", () => {
  assert.equal(redirectOld("/flows", "?bot=sales", ""), "/?bot=sales#/bots/sales/flows");
  assert.equal(redirectOld("/", "?bot=sales", "#flows"), "/?bot=sales#/bots/sales/flows");
  assert.equal(redirectOld("/", "?bot=sales", ""), "/?bot=sales#/bots/sales/flows");
  assert.equal(redirectOld("/flows", "", ""), "/#/shared/flows");
  assert.equal(redirectOld("/", "", "#flows"), "/#/shared/flows");
});

test("redirectOld sends Connectors and Advanced to Shared's settings, Keys to its keys", () => {
  assert.equal(redirectOld("/", "", "#connectors"), "/#/shared/settings");
  assert.equal(redirectOld("/", "", "#advanced"), "/#/shared/settings");
  assert.equal(redirectOld("/", "", "#keys"), "/#/shared/keys");
});

test("redirectOld leaves a place where it is, and moves one under /flows to /", () => {
  assert.equal(redirectOld("/", "", "#/bots/sales/settings"), null);
  assert.equal(redirectOld("/", "?bot=sales", "#/bots/sales/flows"), null);
  assert.equal(redirectOld("/flows", "?bot=sales", "#/bots/sales/flows"), "/?bot=sales#/bots/sales/flows");
});

test("screenOf puts each place under its bar item and its part of the page", () => {
  const of = (hash) => screenOf(parseRoute(hash));
  assert.deepEqual(of("#/bots"), { tab: "bots", app: "settings" });
  assert.deepEqual(of("#/bots/sales/settings"), { tab: "bots", app: "settings" });
  assert.deepEqual(of("#/bots/sales/flows"), { tab: "bots", app: "flows" });
  assert.deepEqual(of("#/bots/sales/conversations"), { tab: "bots", app: "activity" });
  assert.deepEqual(of("#/conversation/s"), { tab: "conversations", app: "activity" });
  assert.deepEqual(of("#/customer/web/u1"), { tab: "customers", app: "activity" });
  assert.deepEqual(of("#/shared/keys"), { tab: "shared", app: "settings" });
  assert.deepEqual(of("#/shared/flows"), { tab: "shared", app: "flows" });
});

test("editorAddress reloads only when the editor's loaded bot is not the place's", () => {
  const route = (hash) => parseRoute(hash);
  assert.equal(editorAddress(route("#/bots/sales/flows"), "?bot=sales"), null);
  assert.equal(editorAddress(route("#/shared/flows"), ""), null);
  assert.equal(editorAddress(route("#/bots/sales/flows"), ""), "/?bot=sales#/bots/sales/flows");
  assert.equal(editorAddress(route("#/bots/sales/flows"), "?bot=returns"), "/?bot=sales#/bots/sales/flows");
  assert.equal(editorAddress(route("#/shared/flows"), "?bot=sales"), "/#/shared/flows");
  assert.equal(editorAddress(route("#/bots/sales/settings"), ""), null, "not an editor place");
});

test("placeOf gives a bot's own sections to the bot page and the rest to Shared", () => {
  const own = { tab: "bot", fields: [{ owner: "bot", path: "model" }] };
  const model = { tab: "bot", fields: [{ owner: "config", path: "llm.provider" }] };
  const socket = { tab: "connectors", fields: [{ owner: "config", path: "serve.listen" }] };
  const store = { tab: "advanced", fields: [{ owner: "config", path: "store.path" }] };
  const rest = { tab: "flows", fields: [{ owner: "config", path: "library.rest_flow" }] };
  assert.equal(placeOf(own, true), "bot");
  assert.equal(placeOf(model, true), "shared");
  assert.equal(placeOf(socket, true), "shared");
  assert.equal(placeOf(store, true), "shared");
  assert.equal(placeOf(rest, true), null, "the Flows tab's own section is drawn by neither");
});

test("placeOf gives the old Bot tab's sections to local's page when no bot is listed", () => {
  const model = { tab: "bot", fields: [{ owner: "config", path: "llm.provider" }] };
  const socket = { tab: "connectors", fields: [{ owner: "config", path: "serve.listen" }] };
  assert.equal(placeOf(model, false), "bot");
  assert.equal(placeOf(socket, false), "shared");
});

test("fieldPlace tells a bot's key, an overridable Shared field and a process field apart", () => {
  assert.equal(fieldPlace({ owner: "bot", path: "model", per_bot: "shared" }), "bot");
  assert.equal(fieldPlace({ owner: "config", path: "memory.window_turns", per_bot: "override" }), "both");
  assert.equal(fieldPlace({ owner: "config", path: "store.path", per_bot: "shared" }), "shared");
});

test("ago words a time in minutes, hours and days, and a future time as just now", () => {
  const now = 10 * 86_400_000;
  assert.equal(ago(now - 20_000, now), "just now");
  assert.equal(ago(now + 60_000, now), "just now");
  assert.equal(ago(now - 4 * 60_000, now), "4 min ago");
  assert.equal(ago(now - 3 * 3_600_000, now), "3 h ago");
  assert.equal(ago(now - 30 * 3_600_000, now), "yesterday");
  assert.equal(ago(now - 12 * 86_400_000, now), "12 days ago");
  assert.equal(ago(null, now), "never");
});

test("sharedDefault finds the shared flow a bot runs as its default, with who runs it", () => {
  const list = {
    flows: [{ id: "faq", latest_version: 2 }],
    default: "order",
    used_by: { order: ["sales", "returns"] },
  };
  assert.deepEqual(sharedDefault(list, "sales"), { id: "order", usedBy: ["sales", "returns"] });
});

test("sharedDefault is null for a bot's own default, no default, or a default no flow is", () => {
  const used = { order: ["sales"] };
  assert.equal(sharedDefault({ flows: [{ id: "order" }], default: "order", used_by: used }, "sales"), null);
  assert.equal(sharedDefault({ flows: [], used_by: used }, "sales"), null);
  assert.equal(sharedDefault({ flows: [], default: "gone" }, "sales"), null);
  assert.equal(sharedDefault({ flows: [], default: "order", used_by: used }, "returns"), null);
  assert.equal(sharedDefault({ flows: [], default: "order", used_by: used }, null), null);
});

test("usedByText names the bots that run a shared flow, and says when none does", () => {
  assert.equal(usedByText(["sales", "returns"]), "used by sales, returns");
  assert.equal(usedByText(["sales"]), "used by sales");
  assert.equal(usedByText([]), "used by no bot");
  assert.equal(usedByText(undefined), "used by no bot");
});

test("activeLabel words the offered windows, and none as any time", () => {
  assert.equal(activeLabel(5), "active in the last 5 min");
  assert.equal(activeLabel(30), "active in the last 30 min");
  assert.equal(activeLabel("120"), "active in the last 2 h");
  assert.equal(activeLabel(0), "any time");
  assert.equal(activeLabel(undefined), "any time");
});

// ---- A bot's settings over Shared (page plan 3e, 3f; step O6) ----
import {
  keyChoices, overrideText, valueText, isAccountPath, PAGE_TOKEN,
} from "../src/ui/view.mjs";

const vaultOf = (...entries) => entries.map(([name, set, paths]) => ({
  name, set, referenced_by: (paths || []).map((path) => ({ name, path, used_for: "" })),
}));

test("keyChoices offers Shared's key apart and the saved ones without it or the page's token", () => {
  const row = { keys: { "llm.api_key_env": { own: null, shared: { name: "OPENROUTER_API_KEY", set: true } } } };
  const vault = vaultOf(["OPENROUTER_API_KEY", true, ["llm.api_key_env"]], [PAGE_TOKEN, true],
    ["NS_BOT_SALES_LLM_KEY", true, ["bots.sales.llm.api_key_env"]], ["SPARE", false]);
  const got = keyChoices("llm.api_key_env", "returns", row, vault);
  assert.deepEqual(got.current, { kind: "shared", name: "OPENROUTER_API_KEY", set: true });
  assert.deepEqual(got.shared, { name: "OPENROUTER_API_KEY", set: true });
  assert.deepEqual(got.saved, [{ name: "NS_BOT_SALES_LLM_KEY", set: true }, { name: "SPARE", set: false }]);
});

test("keyChoices marks the bot's own variable current, listed even when the vault lacks it", () => {
  const row = { keys: { "llm.api_key_env": {
    own: { name: "NS_BOT_SALES_LLM_KEY", set: false }, shared: { name: "OPENROUTER_API_KEY", set: true } } } };
  const got = keyChoices("llm.api_key_env", "sales", row, vaultOf(["SPARE", true]));
  assert.deepEqual(got.current, { kind: "own", name: "NS_BOT_SALES_LLM_KEY", set: false });
  assert.deepEqual(got.saved.map((s) => s.name), ["NS_BOT_SALES_LLM_KEY", "SPARE"]);
});

test("keyChoices gives Telegram no Shared default and leaves out a token another bot names", () => {
  const row = { keys: { telegram_token_env: { own: { name: "TG_SALES", set: true }, shared: null } } };
  const vault = vaultOf(["TG_SALES", true, ["bots.sales.telegram_token_env"]],
    ["TG_RETURNS", true, ["bots.returns.telegram_token_env"]], ["TG_SPARE", false]);
  const got = keyChoices("telegram_token_env", "sales", row, vault);
  assert.equal(got.shared, null);
  assert.deepEqual(got.saved.map((s) => s.name), ["TG_SALES", "TG_SPARE"]);
  const none = keyChoices("telegram_token_env", "new", { keys: {} }, vault);
  assert.deepEqual(none.current, { kind: "none", name: null, set: false });
});

test("overrideText counts and names the bots that set their own value, and is empty for none", () => {
  assert.equal(overrideText(["sales", "returns"]), "2 bots set their own: sales, returns");
  assert.equal(overrideText(["sales"]), "1 bot sets its own: sales");
  assert.equal(overrideText([]), "");
  assert.equal(overrideText(undefined), "");
});

test("valueText words a flag, a list, a number and an unwritten value as its default", () => {
  assert.equal(valueText({ default: "off" }, true), "on");
  assert.equal(valueText({ default: "on" }, false), "off");
  assert.equal(valueText({ default: "6" }, 10), "10");
  assert.equal(valueText({ default: "none" }, ["a", "b"]), "a, b");
  assert.equal(valueText({ default: "openrouter" }, null), "default: openrouter");
  assert.equal(valueText({ default: "openrouter" }, "  "), "default: openrouter");
});

test("isAccountPath knows the provider account keys and nothing else", () => {
  for (const path of ["llm.provider", "llm.base_url", "llm.api_key_env", "llm.emitter.api_key_env"]) {
    assert.equal(isAccountPath(path), true, path);
  }
  for (const path of ["llm.emitter.model", "memory.window_turns", "chat.elements"]) {
    assert.equal(isAccountPath(path), false, path);
  }
});
