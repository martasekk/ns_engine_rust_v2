# Plans: what is open (index, 30 Nov 2026)

Every plan, spec, design note and step list for this repo lives in `docs/plans/` as `YYYY-MM-DD-<topic>.md`.
This file is the index: one row per plan that still has open items. Add the row when you write a plan; update it
the same day a step lands. When a plan's last item closes, or a newer plan replaces it, `git mv` it to
`docs/plans/archive/` and drop its row. A partly stale plan is rewritten in place, current state first. Never two
live plans for one topic: extend the existing one.

## Open

| Plan | What it is | State | Left |
|---|---|---|---|
| `2026-11-30-architecture-cleanup.md` | Brings the workspace under the owner's guardrails (`docs/rust-guardrails.md`): one `node scripts/verify.mjs`, a dependency-direction check, the lint ratchet, the project `CLAUDE.md`, then the app split and the carried-over findings. Replaces the rules-rebuild plan (archived 30 Nov) | Approved 30 Nov; Phase 0 (the harness) built on branch `architecture-cleanup`, not merged | Phases 1-8, each with its own plan and approval; Phases 1 (engine, llm, testkit, app), 2, 3 and 7 wait until `retrieval-eval` and `remote-encoder` land or close |
| `2026-11-26-flow-editor-fixes.md` | The flow editor (`ns-app admin`, `/flows`): its fixes, and since 1 Dec a test chat that runs real engine turns on the open flow against a made-up shop | Fixes on branch `flow-editor-fixes`; test chat on `flow-test-chat` (stacked on it), committed 1 Dec. Neither merged | Merge both; items 13-16; the owner's go-ahead on the three-lane map; whether a detail remembered mid-turn should open its tool in the same turn (engine) |
| `2026-11-26-recall-cost.md` | Three places where a turn pays the encoder for nothing: every counted use of a fact is embedded again, the same hybrid search runs two or three times a turn, and the search budget does not end a slow call | Approved 27 Nov; RC-1 to RC-3 built on branch `recall-cost` and merged into main 27 Nov | Left: the items of section 5; a before-and-after eval run needs `remote-encoder` |

## Not in this folder yet

These live outside this branch; whoever owns them moves them here (and adds a row) when they land on main:
- The flow-engine merge plan described in `MERGE_INSTRUCTIONS.txt` (untracked in the main checkout).

## Archive

`archive/` holds the September plans and design specs (m1-m12, provider, pointer, multi-conversation and
multi-tenant runtime, settings vault; neuro-symbolic, evolution, memory and engine-structure designs), moved from
`docs/superpowers/` on 24 Nov 2026. Their checkboxes were never ticked, so their state was not verified item by
item: the code has moved on since. If one still has an open item, write it into a current plan with a row here
instead of reviving the old file.
