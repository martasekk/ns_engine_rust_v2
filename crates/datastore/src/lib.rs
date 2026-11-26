//! The public datastore: what a company chooses to tell its customers, in a
//! shape the chatbot, the importer and any later reader agree on.
//!
//! - `contract`: the two document types and the rules a document must pass
//!   before it is written or believed (`docs/datastore-contract.md`).
//! - `meili`: the client for the index service that holds them.
//! - `transport`: how the crate reaches a service over HTTP, and the scripted
//!   double every test uses in its place.
//! - `shop`: what is asked of a shop, whatever runs it, a shop held in memory
//!   for tests, and the first real platform, PrestaShop (its settings and its
//!   mapping so far).
//!
//! The PrestaShop source itself, the importer and the tools arrive in the later
//! steps of `docs/plans/2026-11-26-public-datastore.md`.

mod contract;
mod error;
mod meili;
mod shop;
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
pub use shop::{
    Changes, ConditionGrade, MemorySource, OrderLines, PageToken, PrestaShopSettings, ProductPage,
    ShopSource, SkipReason, Skipped, SourceCursor, Stock, StockCheck, StockLevel, StockView,
};
pub use transport::{
    ApiKey, AuthScheme, Method, Request, ReqwestTransport, Response, ScriptedTransport,
    SearchTransport, SentRequest, TransportFailure,
};
