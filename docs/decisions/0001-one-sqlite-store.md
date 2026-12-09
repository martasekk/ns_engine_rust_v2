# 0001. One process serves every bot from one SQLite store

Accepted 9 Dec 2026 by the owner (one-process plan, `docs/plans/2026-12-09-one-process.md`, Q5).
Raised as risk R4 in `docs/architecture.html`.

## Context

One `ns-app serve` process runs every bot of a deployment: one company, several bots, each a
persona and a flow over shared settings. Since the one-process plan, the settings page runs in the
same process, and a bot that is added, changed or removed is rebuilt on its own while the others
serve.

All state lives in one SQLite file, `ns.sqlite` (`[store] path`): every conversation's event log,
the facts about each customer (shared by the bots), the inbox that every message is written to
before it runs, and the full-text search over all of it. The store is one `rusqlite` connection
behind a `tokio::Mutex` (`crates/memory-sqlite`), so every store call in the process runs one at a
time.

The bots are tokio tasks, not operating-system processes. They share the store connection, the
model clients and the listeners. That is what makes rebuilding one bot cheap and safe: its waiting
messages stay in its queue or the inbox, and the new engine reads the same store.

## Decision

A deployment is one process on one machine with one SQLite file. It grows by a bigger machine, not
by more processes. Nothing in this plan prepares for a second process sharing the store.

## Consequences

- **The ceiling is one machine.** Two replicas cannot share the inbox or the logs, so there is no
  horizontal scaling and no high availability. While serve is down, no bot answers; the messages
  that platforms deliver meanwhile are retried by the platform, and those already stored are
  answered after the restart.
- **Every store call waits for the one connection.** At today's load this costs little: the inbox
  added a median of 6-11 ms per message on the development PC (one-process plan, D5). The cost
  grows with concurrent turns, not with the number of bots.
- **One bot can stop the rest only through the process.** A changed bot that does not build is
  refused and the others serve (at start too, when serve is kept up), but a panic or a resource leak that takes the process down takes every
  bot with it.
- **Operations stay simple.** One file to back up, one process to supervise, no database server,
  no migrations across machines. Fine for one company and low thousands of conversations a day.

## When to revisit

Any one of these makes the decision wrong:

- one company needs high availability: a second process that takes over, or serves beside the
  first;
- turns measurably wait on the store: the connection's lock, not the model, is where a turn's time
  goes;
- a bot must be isolated from the others in its own process (a crash, memory or a different
  release);
- one deployment has to serve more than one company again.

The move then is to change the store, not the engine. The engine and the channels reach the store
only through the ports in `crates/core/src/traits.rs` (`MemoryStore`, `Inbox`), so:

1. move every store call behind one blocking choke point (cleanup plan, Phase 7), which also
   takes the queries off the async threads;
2. add a store adapter on a database server that several processes can share, implementing the
   same ports, with the inbox's claim made safe across processes;
3. only then run more than one process, or one per bot.
