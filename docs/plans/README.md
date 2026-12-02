# Plans: what is open (index, 30 Nov 2026)

Every plan, spec, design note and step list for this repo lives in `docs/plans/` as `YYYY-MM-DD-<topic>.md`.
This file is the index: one row per plan that still has open items. Add the row when you write a plan; update it
the same day a step lands. When a plan's last item closes, or a newer plan replaces it, `git mv` it to
`docs/plans/archive/` and drop its row. A partly stale plan is rewritten in place, current state first. Never two
live plans for one topic: extend the existing one.

## Open

| Plan | What it is | State | Left |
|---|---|---|---|
| `2026-11-30-architecture-cleanup.md` | Brings the workspace under the owner's guardrails (`docs/rust-guardrails.md`): one `node scripts/verify.mjs`, a dependency-direction check, the lint ratchet, the project `CLAUDE.md`, then the app split and the carried-over findings. Replaces the rules-rebuild plan (archived 30 Nov) | Approved 30 Nov; Phase 0 (the harness) merged into main 30 Nov (`d6a8bc1`) | Phases 1-8, each with its own plan and approval. The two eval branches it waited for were merged 2 Dec, so nothing blocks Phase 1 |
| `2026-11-26-flow-editor-fixes.md` | The flow editor (`ns-app admin`, `/flows`): its fixes, and since 1 Dec a test chat that runs real engine turns on the open flow against a made-up shop, and the three-lane map | Fixes on branch `flow-editor-fixes`; test chat on `flow-test-chat` (stacked on it), committed 1 Dec; both merged into main 2 Dec | Items 13-16 (canvas view only). Section 8, the company map (the company’s flows as one bot, lit by test-chat turns), built and checked 2 Dec on branch `company-map`, not merged. The mid-turn question is answered by `2026-12-01-flow-offer-mid-turn.md` |
| `2026-11-26-recall-cost.md` | Three places where a turn pays the encoder for nothing: every counted use of a fact is embedded again, the same hybrid search runs two or three times a turn, and the search budget does not end a slow call | Approved 27 Nov; RC-1 to RC-3 built on branch `recall-cost` and merged into main 27 Nov | Left: the items of section 5; the before-and-after eval run (`remote-encoder` merged 2 Dec, so it can run now) |
| `2026-12-01-flow-offer-mid-turn.md` | A flow's tool offer and "still needed" note are recomputed after `remember_fact`/`forget_fact`/`forget_all` inside a turn, so a tool unlocked by the last detail can run in the same turn | Approved and built 1 Dec on branch `claude/unruffled-goodall-dc8656`, merged into main 2 Dec | Try the `order_status` case in the test chat on a model that answers in time: tried 2 Dec on `openrouter/free`, inconclusive (second turns timed out on both builds); then archive this plan |
| `2026-11-26-public-datastore.md` | A Meilisearch index of each company’s public information (the catalogue from the shop’s API, FAQ, staff), an importer that keeps fast-selling single items fresh, and three tools for the chatbot (`search_products`, `get_product`, `search_info`). First shop: repasovnik.cz (PrestaShop) | DS-1 to DS-7 done and reviewed on branch `datastore`, merged into main 2 Dec. It does nothing without a `[datastore]` section | DS-8: the scripted tests are done and merged into main 2 Dec; left is the manual run against the real index, which needs Q3 and an `init` or full sync first, since the index dates from 26 Nov; the owner: Q2, Q3, Q5-Q7, and confirming Q12-Q14 |
| `2026-11-26-classifier-router.md` | Chooses a turn’s tier with a typed-decision model (Jev) instead of cue words; the answer is recorded so replay stays exact; the keyword router stays the default | Planned 26 Nov, not reviewed; JR-1 merged 27 Nov; the plan merged into main 2 Dec | JR-2 to JR-8 wait on the approvals of its section 5 and Q1-Q4. Build on flow switching’s Jev client (FS-4) rather than a second one |
| `2026-11-26-retrieval-split-eval.md` | `ns-app eval-recall`: for labelled questions, whether the fact that holds the answer was in front of the model and whether the reply was right, so errors split into search, routing and reply. Includes the hosted encoder for hybrid recall (`[recall] encoder = "remote"`) | RQ-1 to RQ-4 done and reviewed; branches `retrieval-eval` and `remote-encoder` merged into main 2 Dec; RQ-6 read 2 Dec: 30 of 30 errors on the search side (lexical recall showed the gold fact for 22 of 52, hosted hybrid for 50 of 52) | The owner picks the next recall work (RQ-6 log: hybrid live pass, lexical folding, or both); RQ-5 (product questions) waits on DS-8 and Q3; RQ-6 again after RQ-5 |
| `2026-12-02-flow-switching.md` | One bot per company: a general chatbot that tells the customer what it can help with, and switches a flow on when Jev (the classifier of `2026-11-26-classifier-router.md`) says the message is about it; the flow editor moves into the company page and the test chat runs on the company model | Approved 2 Dec; branch `flow-switching`; FS-1 to FS-6 built and live-checked 2 Dec, merged into main 2 Dec | A live run on a paid model; D4 (hosted Jev for customer text) before production switches flows |
| `2026-12-02-flow-handoffs.md` | The company’s flows as a graph: an action lists ordered, conditional edges (on done or refused, and on a detail’s value) to the next flow, back-edges to earlier flows included (clearing named details on the way); a rest node per company (the general bot or a chosen flow), no automatic return. Switches inside the turn without asking Jev, recorded and replayable. Inert where fewer than two flows run, so production is unchanged | Drafted 2 Dec, widened to a graph, conditional edges and a rest node the same day; reviewed twice; approved 2 Dec; branch `flow-handoffs`, stacked on `company-map`; FH-1 to FH-4 done 2 Dec, live run on a paid model | FH-1 to FH-4 |
| `2026-12-02-flow-closing.md` | Lets "that's all, thanks" end a flow that still waits for a detail, without letting a side question asked mid-flow end it: either a new `closing` option for Jev (proposed) or a second, higher bar for `general`, chosen after measuring both on Jev. Test chat only, as the switch is | Drafted 2 Dec, waiting for the owner; branch `flow-closing`, stacked on `flow-handoffs` | FC-1 to FC-3 |

## Not in this folder yet

These live outside this branch; whoever owns them moves them here (and adds a row) when they land on main:
- The flow-engine merge plan described in `MERGE_INSTRUCTIONS.txt` (untracked in the main checkout).

## Archive

`archive/` holds the September plans and design specs (m1-m12, provider, pointer, multi-conversation and
multi-tenant runtime, settings vault; neuro-symbolic, evolution, memory and engine-structure designs), moved from
`docs/superpowers/` on 24 Nov 2026. Their checkboxes were never ticked, so their state was not verified item by
item: the code has moved on since. If one still has an open item, write it into a current plan with a row here
instead of reviving the old file.
