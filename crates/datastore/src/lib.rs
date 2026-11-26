//! The public datastore: what a company chooses to tell its customers, in a
//! shape the chatbot, the importer and any later reader agree on.
//!
//! - `contract`: the two document types and the rules a document must pass
//!   before it is written or believed (`docs/datastore-contract.md`).
//! - `meili`: the client for the index service that holds them.
//! - `transport`: how that client reaches the service, and the scripted
//!   double every test uses in its place.
//!
//! The shop source, the importer and the tools arrive in the later steps of
//! `docs/plans/2026-11-26-public-datastore.md`.

mod contract;
mod error;
mod meili;
mod transport;

pub use contract::{
    Availability, Currency, InfoDoc, InfoId, InfoKind, Money, Product, ProductId, Quantity,
    StockPatch, UnixSeconds, CONTRACT_VERSION,
};
pub use error::DatastoreError;
pub use meili::{
    Excerpt, Filter, Hit, IndexSettings, IndexUid, MeiliClient, Order, SearchPage, SearchQuery,
    Sort, TaskUid,
};
pub use transport::{
    ApiKey, Method, Request, ReqwestTransport, Response, ScriptedTransport, SearchTransport,
    SentRequest, TransportFailure,
};
