//! Evolution pass (spec docs/plans/archive/2026-09-02-evolution-pass-design.md):
//! mine → propose → gate → apply → ledger. Pure library; ns-app drives it.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, removed crate by crate in Phase 1
pub mod client_eval;
pub mod consolidate;
pub mod evaluate;
pub mod files;
pub mod fitness;
pub mod kappa;
pub mod ledger;
pub mod local;
pub mod mine;
pub mod notes;
pub mod pass;
pub mod symbolic;
