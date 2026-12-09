#!/usr/bin/env node
// The one verify command (docs/rust-guardrails.md, "One command"). Agents, humans and any CI run exactly this:
//
//     node scripts/verify.mjs
//
// It stops at the first failing step. Builds go to target/verify with -j 8 (this PC: at most two cargo builds at
// once, 8 jobs each). `cargo fmt --all` fails on this PC (os error 206), so formatting is checked per package.
// `cargo test` also runs doctests, so there is no separate doctest step.

import { execFileSync, spawnSync } from "node:child_process";
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

// The lint-debt ratchet: how many crate roots still carry
// `#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, ...`.
// Phase 1 of docs/plans/2026-11-30-architecture-cleanup.md removes one per commit and lowers this number with it.
// The check fails both above and below it, so the number always matches the code.
const LINT_DEBT_MAX = 13;
const LINT_DEBT_MARK = "shortcut: lint debt";
const DENIED_LINT_ALLOW = /(allow|expect)\s*\([^)]*clippy::(unwrap_used|expect_used|panic|restriction)\b/;

const CARGO_BUILD = ["--target-dir", join(root, "target", "verify"), "-j", "8"];

function run(name, cmd, args) {
  const started = Date.now();
  console.log(`\n== ${name}: ${cmd} ${args.join(" ")}`);
  const res = spawnSync(cmd, args, { cwd: root, stdio: "inherit" });
  const secs = ((Date.now() - started) / 1000).toFixed(1);
  if (res.status !== 0) {
    console.error(`\nverify: FAILED at "${name}" after ${secs}s (exit ${res.status ?? res.signal}).`);
    process.exit(1);
  }
  console.log(`== ${name}: ok (${secs}s)`);
}

function rustFiles(dir, out = []) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "target" || entry.name.startsWith(".")) continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) rustFiles(path, out);
    else if (entry.name.endsWith(".rs")) out.push(path);
  }
  return out;
}

function lintDebt() {
  const name = "lint-debt ratchet";
  console.log(`\n== ${name}`);
  const files = [...rustFiles(join(root, "crates")), ...rustFiles(join(root, "app"))];
  const marked = files.filter((f) => readFileSync(f, "utf8").includes(LINT_DEBT_MARK));

  // An allow (or expect) of these lints switches the deny off as surely as the marked line does, so outside
  // tests/ it is only accepted on a marked line, where the cap below counts it.
  const unmarked = [];
  for (const f of files) {
    if (/[\\/]tests[\\/]/.test(f)) continue;
    readFileSync(f, "utf8")
      .split(/\r?\n/)
      .forEach((line, i) => {
        if (DENIED_LINT_ALLOW.test(line) && !line.includes(LINT_DEBT_MARK)) unmarked.push(`${f}:${i + 1}`);
      });
  }
  if (unmarked.length > 0) {
    console.error(
      `verify: FAILED at "${name}": these lines allow unwrap_used, expect_used, panic or restriction lints ` +
        `outside tests/:\n  ${unmarked.join("\n  ")}\n` +
        "Handle the error instead (return a Result, or use a typed error); #[test] functions and #[cfg(test)] " +
        "modules are already exempt through clippy.toml.",
    );
    process.exit(1);
  }
  if (marked.length > LINT_DEBT_MAX) {
    console.error(
      `verify: FAILED at "${name}": ${marked.length} files carry "${LINT_DEBT_MARK}", the cap is ${LINT_DEBT_MAX}. ` +
        "New code must not add lint debt: replace unwrap/expect/panic with error handling instead of allowing them.",
    );
    process.exit(1);
  }
  if (marked.length < LINT_DEBT_MAX) {
    console.error(
      `verify: FAILED at "${name}": ${marked.length} files carry "${LINT_DEBT_MARK}" but LINT_DEBT_MAX is ` +
        `${LINT_DEBT_MAX}. Lower LINT_DEBT_MAX in scripts/verify.mjs to ${marked.length} in the same commit.`,
    );
    process.exit(1);
  }
  console.log(`== ${name}: ok (${marked.length} of ${LINT_DEBT_MAX})`);
}

function hasCargoDeny() {
  try {
    execFileSync("cargo", ["deny", "--version"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
}

const started = Date.now();
const packages = JSON.parse(
  execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], { cwd: root, encoding: "utf8" }),
).packages.map((p) => p.name);

// The steps that need no build run first, so a rule break fails in seconds.
for (const pkg of packages) run(`fmt ${pkg}`, "cargo", ["fmt", "-p", pkg, "--", "--check"]);
run("check-deps", process.execPath, [join(root, "scripts", "check-deps.mjs")]);
lintDebt();
// The admin page's scripts (served by crates/admin/src/lib.rs at /ui/<name>): syntax only, nothing runs them here.
const uiDir = join(root, "crates", "admin", "src", "ui");
for (const file of readdirSync(uiDir).filter((n) => n.endsWith(".js") || n.endsWith(".mjs")).sort()) {
  run(`node --check ${file}`, process.execPath, ["--check", join(uiDir, file)]);
}
// The page's pure functions (ui/view.mjs), run as served (page plan Q6). The files are listed here because
// `node --test` takes files and globs, not a directory.
const uiTests = join(root, "crates", "admin", "ui-tests");
const uiTestFiles = readdirSync(uiTests).filter((n) => n.endsWith(".test.mjs")).sort().map((n) => join(uiTests, n));
run("node --test crates/admin/ui-tests/", process.execPath, ["--test", ...uiTestFiles]);
run("clippy", "cargo", ["clippy", "--workspace", "--all-targets", ...CARGO_BUILD, "--", "-D", "warnings"]);
run("test", "cargo", ["test", "--workspace", ...CARGO_BUILD]);
if (hasCargoDeny()) run("cargo-deny", "cargo", ["deny", "check", "advisories", "bans", "sources"]);
else console.log("\n== cargo-deny: not installed, skipped (advisory and source checks only; bans are in check-deps)");

console.log(`\nverify: all steps passed in ${((Date.now() - started) / 1000).toFixed(0)}s.`);
