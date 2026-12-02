#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // shortcut: lint debt, removed crate by crate in Phase 1
pub mod client;
pub mod decide;
pub mod emitter;
pub mod encoder;
pub mod provider;
pub mod reference;
pub mod salvage;
pub mod schema;
pub mod summarizer;
pub mod trace;
pub mod transport;
