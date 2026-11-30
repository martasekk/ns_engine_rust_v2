//! The public datastore: what a company chooses to tell its customers, in a
//! shape the chatbot, the importer and any later reader agree on.
//!
//! - `contract`: the two document types and the rules a document must pass
//!   before it is written or believed (`docs/datastore-contract.md`).
//! - `meili`: the client for the index service that holds them.
//! - `transport`: how the crate reaches a service over HTTP, and the scripted
//!   double every test uses in its place.
//! - `shop`: what is asked of a shop, whatever runs it, a shop held in memory
//!   for tests, and the first real platform, PrestaShop.
//! - `sync`: the decisions of a sync (swap guard, full-sync merge, comparison
//!   and quick diff) as pure functions over the index's state.
//!
//! - `config`: the `[datastore]` section of a company's configuration and
//!   the keys it names.
//! - `info`: info documents read from a folder of Markdown files.
//!
//! - `lock`: one writer per company, a lock file beside the config.
//!
//! - `tools`: the chatbot's three tools over the indexes, `search_products`,
//!   `get_product` and `search_info`, with the shop's live check.
//!
//! The importer's binary is `src/bin/ns-datastore.rs`, `watch` included.

mod config;
mod contract;
mod error;
mod info;
mod lock;
mod meili;
mod shop;
mod sync;
mod tools;
mod transport;

pub use config::{
    append_env, config_dir, env_file, DatastoreConfig, EnvName, IndexNames, InfoIndex,
    LiveStockConfig, Secrets, SourceConfig, SourceKind, TenantId, TimeOfDay, ENV_FILE, TENANT_DIR,
};
pub use contract::{
    Availability, Currency, InfoDoc, InfoId, InfoKind, Money, Product, ProductId, Quantity,
    StockPatch, UnixSeconds, CONTRACT_VERSION,
};
pub use error::DatastoreError;
pub use info::{parse_info, read_info_dir};
pub use lock::{lock_path, WriterLock, LOCK_SUFFIX};
pub use meili::{
    CreatedKey, DocumentPage, Excerpt, Filter, Hit, IndexPattern, IndexSettings, IndexUid,
    KeyAction, KeyUid, MeiliClient, Order, SearchPage, SearchQuery, Sort, TaskUid,
};
pub use shop::{
    Changes, ConditionGrade, MemorySource, OrderLines, PageToken, PrestaShopSettings,
    PrestaShopSource, ProductPage, ShopSource, SkipReason, Skipped, SourceCursor, Stock,
    StockCheck, StockLevel, StockView,
};
pub use sync::{
    compare, merge, quick, swap_guard, Comparison, ComparisonDiff, Force, IndexState, IndexedStock,
    KeepSold, MergeCounts, Merged, QuickWrites, Refusal, Verdict, ViewOutcome, STATE_FIELDS,
};
pub use sync::{
    CompareReport, CursorUse, FullReport, Importer, InfoReport, InitReport, Leftover, Outcome,
    QuickReport, RefusalText, StatusReport, SyncState,
};
pub use sync::{LastRuns, Layer, Next, Schedule, Watch};
pub use tools::{Catalogue, GetProduct, SearchInfo, SearchProducts, LIVE_CHECK_LIMIT};
pub use transport::{
    ApiKey, AuthScheme, Method, Request, ReqwestTransport, Response, ScriptedTransport,
    SearchTransport, SentRequest, TransportFailure,
};
