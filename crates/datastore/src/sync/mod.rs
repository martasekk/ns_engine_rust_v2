//! The importer's side of keeping the index fresh (section 2 of
//! `docs/plans/2026-11-26-public-datastore.md`).
//!
//! - `decide`: the four decisions, as pure functions over the index's state
//!   and a source's answer. Nothing in it calls a source or the index; the
//!   importer reads both, hands them in, and writes what comes out.

mod decide;

pub use decide::{
    compare, merge, quick, swap_guard, Comparison, ComparisonDiff, Force, IndexState, IndexedStock,
    KeepSold, MergeCounts, Merged, QuickWrites, Refusal, Verdict, ViewOutcome, STATE_FIELDS,
};
