#!/usr/bin/env node
// Dependency-direction check (docs/rust-guardrails.md, "Direction check"; the layer map is in
// docs/plans/2026-11-30-architecture-cleanup.md, section 3).
//
// For each rule, `cargo tree -e normal` lists every crate the package pulls in at run time, direct or transitive
// (dev-dependencies are exempt). A forbidden crate anywhere in that tree fails the check, and the message says what
// to do instead. Run from anywhere: node scripts/check-deps.mjs

import { execFileSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");

const INFRASTRUCTURE = [
  "ns-identity",
  "ns-llm",
  "ns-memory-sqlite",
  "ns-channel-hub",
  "ns-channel-cli",
  "ns-channel-tcp",
  "ns-channel-http",
  "ns-pointer",
  "ns-components-std",
  "ns-datastore",
];
const BINARIES = ["ns-app"];
// The configuration layer beside the binary (docs/plans/2026-12-09-one-process.md, 3a, Q8). It is not
// infrastructure: it may use the infrastructure crates, ns-engine and ns-evolution for their config types.
const SETTINGS = "ns-settings";
// The only library crates that may depend on ns-settings: ns-admin, the settings page (one-process plan, C1).
const SETTINGS_USERS = ["ns-admin"];

// Each rule: the packages it covers, a test for a forbidden dependency name, and the fix to print.
const RULES = [
  {
    packages: ["ns-core"],
    forbidden: (dep) => ["tokio", "reqwest", "rusqlite"].includes(dep) || dep.startsWith("ns-"),
    fix: "ns-core is the domain and the ports: no runtime, no I/O, no other workspace crate. Put the code in an infrastructure crate and reach it through a trait in core/src/traits.rs.",
  },
  {
    packages: ["ns-provenance"],
    forbidden: (dep) =>
      ["tokio", "reqwest", "rusqlite"].includes(dep) || (dep.startsWith("ns-") && dep !== "ns-core"),
    fix: "ns-provenance is pure logic over ns-core types: no runtime, no I/O, and no workspace crate but ns-core.",
  },
  {
    packages: ["ns-engine"],
    forbidden: (dep) =>
      ["ns-llm", "ns-memory-sqlite", "reqwest", "rusqlite"].includes(dep) || dep.startsWith("ns-channel-"),
    fix: "ns-engine is the application layer: it talks to models, stores and channels only through the ports in ns-core. The binary wires the implementations in.",
  },
  {
    packages: INFRASTRUCTURE,
    forbidden: (dep) => ["ns-engine", "ns-evolution"].includes(dep),
    fix: "infrastructure implements ports from ns-core and must not depend on the application crates. Move the shared type into ns-core.",
  },
  {
    packages: "every library crate",
    forbidden: (dep) => dep === SETTINGS,
    exempt: [SETTINGS, ...SETTINGS_USERS],
    fix: "ns-settings is the configuration layer beside the binary: no library crate but ns-admin may depend on it. Pass the plain values the crate needs instead.",
  },
  {
    packages: "every library crate",
    forbidden: (dep) => ["ns-app", "ns-testkit"].includes(dep),
    fix: "test and eval support (ns-testkit) and the binary (ns-app) are never normal dependencies of a library. Use [dev-dependencies] for tests.",
  },
];

function cargo(args) {
  try {
    return execFileSync("cargo", args, {
      cwd: root,
      encoding: "utf8",
      maxBuffer: 64 * 1024 * 1024,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (err) {
    console.error(`check-deps: \`cargo ${args.join(" ")}\` failed:\n${err.stderr ?? err.message}`);
    process.exit(2);
  }
}

const members = JSON.parse(cargo(["metadata", "--format-version", "1", "--no-deps"])).packages.map(
  (p) => p.name,
);

// Every runtime dependency name of `pkg`, without the package itself.
const treeCache = new Map();
function runtimeDeps(pkg) {
  if (!treeCache.has(pkg)) {
    const out = cargo(["tree", "-p", pkg, "-e", "normal", "--prefix", "none"]);
    const names = out
      .split(/\r?\n/)
      .slice(1) // the first line is the package itself
      .map((line) => line.split(" ")[0])
      .filter(Boolean);
    treeCache.set(pkg, new Set(names));
  }
  return treeCache.get(pkg);
}

const failures = [];
for (const rule of RULES) {
  const packages =
    rule.packages === "every library crate"
      ? members.filter((m) => !BINARIES.includes(m) && !(rule.exempt ?? []).includes(m))
      : rule.packages;
  for (const pkg of packages) {
    if (!members.includes(pkg)) {
      failures.push(`${pkg}: named in scripts/check-deps.mjs but not a workspace member. Update the rule.`);
      continue;
    }
    const bad = [...runtimeDeps(pkg)].filter(rule.forbidden).sort();
    if (bad.length > 0) failures.push(`${pkg} must not depend on: ${bad.join(", ")}. ${rule.fix}`);
  }
}

if (failures.length > 0) {
  for (const f of failures) console.error(f);
  process.exit(1);
}
console.log(`check-deps: ${RULES.length} rules hold across ${members.length} workspace members.`);
