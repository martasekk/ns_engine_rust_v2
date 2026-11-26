//! The public datastore: what a company chooses to tell its customers, in a
//! shape the chatbot, the importer and any later reader agree on.
//!
//! This crate starts with the contract alone (`docs/datastore-contract.md`):
//! the two document types and the rules a document must pass before it is
//! written or believed. The index, the shop source and the tools arrive in the
//! later steps of `docs/plans/2026-11-26-public-datastore.md`.

mod contract;
mod error;

pub use contract::{
    Availability, Currency, InfoDoc, InfoId, InfoKind, Money, Product, ProductId, Quantity,
    UnixSeconds, CONTRACT_VERSION,
};
pub use error::DatastoreError;
