#!/usr/bin/env bash
# The gate for any branch: fmt, clippy and tests, judged on the files the branch changed.
#
#   bash docs/gate.sh "-p ns-core" flow
#   bash docs/gate.sh "-p ns-engine -p ns-app" --test flow
#
# Arg 1: the cargo package flags. Remaining args: passed to `cargo test` after the packages.
#
# `main` is not fmt- or clippy-clean as a whole (11 unformatted files on 26 Nov 2026), so this gate judges
# only the .rs files changed since the branch left `main`, plus uncommitted and untracked ones: none of
# them may have a fmt diff or a clippy warning. Prints PASS or FAIL as its last line.
#
# Base commit: `git merge-base HEAD main`. On `main` itself that is HEAD, so only uncommitted work is judged.
#   GATE_BASE=<commit> overrides it.
# Build folder: `target` in the main checkout; for a worktree `<main>-<name>`, `cargo-targets/<name>` beside
#   the main checkout, so every worktree builds into its own folder. GATE_TARGET_DIR=<path> overrides it.
set -u
cd "$(dirname "$0")/.." || exit 2
if [ $# -lt 1 ]; then echo 'usage: bash docs/gate.sh "<-p crate ...>" [cargo test args]'; exit 2; fi
PKGS=$1
shift

BASE=${GATE_BASE:-$(git merge-base HEAD main 2>/dev/null)}
if [ -z "$BASE" ]; then echo "gate: no base commit (is there a local main branch?). Set GATE_BASE."; exit 2; fi

here=$(git rev-parse --show-toplevel)
main_wt=$(git worktree list --porcelain | sed -n '1s/^worktree //p')
if [ "$here" = "$main_wt" ]; then
  TD=$here/target
else
  name=$(basename "$here")
  name=${name#"$(basename "$main_wt")-"}
  TD=$(dirname "$main_wt")/cargo-targets/$name
fi
TD=${GATE_TARGET_DIR:-$TD}
echo "base: $(git rev-parse --short "$BASE")   build folder: $TD"

changed=$( { git diff --name-only "$BASE"; git ls-files --others --exclude-standard; } | grep '\.rs$' | sort -u)
echo "changed .rs files:"; echo "${changed:-(none)}" | sed 's/^/  /'
fail=0

# 1. fmt: no diff in a changed file. A check that could not read a file (Windows "os error 206", path too
#    long) would otherwise look like a clean one, so it fails the gate.
fmtraw=$(cargo fmt --all -- --check 2>&1)
if echo "$fmtraw" | grep -q 'os error'; then
  echo "FMT: cargo fmt could not check every file:"; echo "$fmtraw" | grep 'os error' | head -5 | sed 's/^/  /'; fail=1
fi
fmt=$(echo "$fmtraw" | grep '^Diff in' | sed -E 's/^Diff in (.*) at line ([0-9]+).*/\1:\2/' | tr '\\' '/')
for f in $changed; do
  hits=$(echo "$fmt" | grep -F "/$f:" || true)
  if [ -n "$hits" ]; then echo "FMT: $f is not rustfmt-clean:"; echo "$hits" | sed 's/^/  /'; fail=1; fi
done

# 2. clippy: no warning or error located in a changed file, and no compile error anywhere.
clip=$(cargo clippy $PKGS --all-targets --target-dir "$TD" -j 8 --message-format short 2>&1)
if echo "$clip" | grep -qE '^error(\[E[0-9]+\])?:|: error(\[E[0-9]+\])?:'; then
  if echo "$clip" | grep -E ': error' | grep -v 'large size difference between variants' | grep -q .; then
    echo "CLIPPY: compile errors:"; echo "$clip" | grep -E ': error' | head -20; fail=1
  fi
fi
for f in $changed; do
  hits=$(echo "$clip" | tr '\\' '/' | grep -E "^$f:[0-9]+:[0-9]+: (warning|error)" || true)
  if [ -n "$hits" ]; then echo "CLIPPY: $f:"; echo "$hits" | sed 's/^/  /'; fail=1; fi
done

# 3. tests.
out=$(cargo test $PKGS --target-dir "$TD" -j 8 "$@" 2>&1)
code=$?
echo "$out" | grep -E '^test result|FAILED|panicked|^error' | head -40
if [ $code -ne 0 ]; then echo "TESTS: cargo test exited $code"; fail=1; fi

if [ $fail -eq 0 ]; then echo PASS; else echo FAIL; fi
exit $fail
