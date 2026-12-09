# Decisions

One file per decision that shapes the system and would be costly to reverse: `NNNN-<topic>.md`,
numbered in order, never renumbered. Each says the context, the decision, its consequences and
when to revisit it. A decision replaced by a later one keeps its file, with a line at the top
naming the one that replaces it.

| # | Decision | Accepted |
|---|---|---|
| [0001](0001-one-sqlite-store.md) | One process serves every bot from one SQLite store | 9 Dec 2026 |
