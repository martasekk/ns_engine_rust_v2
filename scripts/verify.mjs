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
  const marked = [...rustFiles(join(root, "crates")), ...rustFiles(join(root, "app"))].filter((f) =>
    readFileSync(f, "utf8").includes(LINT_DEBT_MARK),
  );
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

for (const pkg of packages) run(`fmt ${pkg}`, "cargo", ["fmt", "-p", pkg, "--", "--check"]);
run("clippy", "cargo", ["clippy", "--workspace", "--all-targets", ...CARGO_BUILD, "--", "-D", "warnings"]);
run("test", "cargo", ["test", "--workspace", ...CARGO_BUILD]);
run("check-deps", process.execPath, [join(root, "scripts", "check-deps.mjs")]);
lintDebt();
if (hasCargoDeny()) run("cargo-deny", "cargo", ["deny", "check", "advisories", "bans", "sources"]);
else console.log("\n== cargo-deny: not installed, skipped (advisory and source checks only; bans are in check-deps)");

console.log(`\nverify: all steps passed in ${((Date.now() - started) / 1000).toFixed(0)}s.`);
