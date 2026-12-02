//! Evaluation harnesses that drive the engine but are never driven by it.
//!
//! `eval` is the ability set (`ns-app eval`); `paraphrase` is the recall
//! measurement arm (`ns-app eval --paraphrase`); `split` is the pure outcome
//! table of the retrieval split eval (`ns-app eval-recall`). The first two were library modules of
//! `ns-engine` because they began as integration tests and had to become
//! callable from the binary. That made them library code, but it also compiled
//! them into every build of the engine, with nothing on the turn path calling
//! either.
//!
//! They live here instead. `ns-engine` keeps `replay`, `script` and
//! `store::InMemoryStore`, which are *not* test-only despite reading like it:
//! `replay_with` builds a scripted emitter, an in-memory store and a noop
//! consolidator on its ordinary path, and it is the hard dependency of
//! `ns-evolution`'s `verify_patch` gate.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, removed crate by crate in Phase 1
pub mod ablate;
pub mod eval;
pub mod fixtures;
pub mod grading;
pub mod knobs;
pub mod paraphrase;
pub mod split;
pub mod ties;
