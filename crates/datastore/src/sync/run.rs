//! The importer's one-shot runs: `init`, a full sync, a comparison, a quick
//! sync, `sync-info` and `status` (section 2 of the plan, and DS-5b).
//!
//! Each run reads what it needs from the index, asks the source, hands both
//! to a decision of `decide.rs`, and writes what comes out. Three rules hold
//! in all of them:
//! - **Every write is waited for** before the next is sent, so the order in
//!   which they are listed below is the order in which they take effect.
//! - **The importer's own document goes last.** The cursor and the run times
//!   in `<prefix>_sync` move only after every index write of the run has
//!   succeeded, so a run that fails is repeated from the same place.
//! - **A state read that skipped a document is a failed read.** An item that
//!   did not read would be missing from every diff, and a diff believes that
//!   the index holds what it was shown. And a state is read only before the
//!   run writes anything to the index it reads: offset paging is stable
//!   only while no write lands between two pages. (One run at a time per
//!   company is DS-5c's lock.)
//!
//! Nothing here names a platform: a run is given a [`ShopSource`].

use super::decide::{
    compare, merge, quick, swap_guard, Comparison, Force, IndexState, IndexedStock, KeepSold,
    MergeCounts, Refusal, Verdict, ViewOutcome, STATE_FIELDS,
};
use crate::config::{append_env, EnvName, IndexNames, Secrets};
use crate::contract::{InfoDoc, Product, ProductId, StockPatch, UnixSeconds};
use crate::error::DatastoreError;
use crate::meili::{
    Filter, IndexPattern, IndexSettings, IndexUid, KeyAction, MeiliClient, TaskUid, POLL_FIRST,
    POLL_MAX,
};
use crate::shop::{ShopSource, SkipReason, Skipped, SourceCursor, Stock, StockLevel};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::time::Duration;

/// How long one write may take to be indexed. A full sync writes about
/// 5,000 documents in five tasks; nobody is waiting on it.
const TASK_WAIT: Duration = Duration::from_secs(600);
/// Documents per read of the index's state.
const READ_PAGE: u32 = 1_000;
/// The id of the one document in `<prefix>_sync`.
const STATE_ID: &str = "state";

/// What the importer keeps between runs, in `<prefix>_sync`. Its own, and not
/// part of the contract.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncState {
    /// The source's cursor, stored as the source returned it.
    pub cursor: Option<SourceCursor>,
    /// The ids the last full sync could not map: a comparison does not fetch
    /// them again until the next full sync.
    pub skipped_ids: Vec<ProductId>,
    /// The last full sync's skips by reason (`no_category`, `invalid:<field>`,
    /// `unreadable`).
    pub skips: BTreeMap<String, u64>,
    pub last_quick: Option<UnixSeconds>,
    pub last_compare: Option<UnixSeconds>,
    pub last_full: Option<UnixSeconds>,
}

#[derive(Serialize, Deserialize)]
struct StateDoc {
    id: String,
    #[serde(flatten)]
    state: SyncState,
}

fn reason_label(reason: SkipReason) -> String {
    match reason {
        SkipReason::NoCategory => "no_category".into(),
        SkipReason::Invalid { field } => format!("invalid:{field}"),
        SkipReason::Unreadable => "unreadable".into(),
    }
}

/// Distinct ids the source exported or returned by id that the listing has
/// on offer: what the swap guard weighs.
fn offered_by_source(export: &[Product], listing: &[StockLevel]) -> usize {
    let listed: BTreeSet<&ProductId> = listing
        .iter()
        .filter(|level| level.stock() != Stock::Gone)
        .map(StockLevel::id)
        .collect();
    export
        .iter()
        .map(Product::id)
        .filter(|id| listed.contains(id))
        .collect::<BTreeSet<_>>()
        .len()
}

/// How a run ended. A refusal is an outcome, not an error: nothing that
/// would have been refused was written, and the importer says why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome<T> {
    Done(T),
    Refused(Refusal),
    /// The source cannot answer what this run asks; it is kept fresh by
    /// the layers that remain.
    NotSupported {
        what: &'static str,
    },
}

/// Whether a run found a `<prefix>_products_next` left by a crashed run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leftover {
    Deleted,
    NoneFound,
}

/// What became of the cursor in a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorUse {
    /// The stored cursor was used and the new one stored.
    Continued,
    /// None was stored: the source was asked for a starting one.
    Started,
    /// The source refused the stored cursor. It was dropped and the source
    /// asked again with none.
    Dropped,
    /// A full sync left the stored cursor alone.
    Kept,
    /// The source cannot say what changed, so there is no cursor.
    NotSupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullReport {
    pub counts: MergeCounts,
    /// On offer as the source itself returned it: what the guard weighed.
    pub offered: usize,
    pub written: usize,
    pub skipped: usize,
    pub leftover: Leftover,
    pub cursor: CursorUse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompareReport {
    pub fetched: usize,
    pub changed: usize,
    pub sold: usize,
    pub restamped: usize,
    pub deleted: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickReport {
    pub products: usize,
    pub gone: usize,
    pub stock: usize,
    pub view: ViewOutcome,
    pub deleted: usize,
    pub skipped: usize,
    pub cursor: CursorUse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InfoReport {
    pub written: usize,
    pub leftover: Leftover,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InitReport {
    pub indexes: Vec<IndexUid>,
    /// The variables written into the `.env`; never their values.
    pub written: Vec<EnvName>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusReport {
    pub in_stock: u64,
    pub on_order: u64,
    pub sold_out: u64,
    pub unknown: u64,
    pub state: SyncState,
}

fn when(at: Option<UnixSeconds>) -> String {
    at.map_or_else(
        || "never".into(),
        |t| format!("at {} (Unix seconds)", t.get()),
    )
}

impl fmt::Display for FullReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let c = &self.counts;
        write!(
            f,
            "full sync: {} documents written, {} on offer (was {}), {} newly sold, {} sold kept, {} sold dropped, {} exported twice, {} exported and not listed, {} skipped by the source",
            self.written, c.on_offer, c.old_on_offer, c.newly_sold, c.sold_kept, c.sold_dropped, c.exported_twice, c.not_listed, self.skipped
        )?;
        if self.leftover == Leftover::Deleted {
            f.write_str("; a products_next left by an earlier run was deleted")?;
        }
        match self.cursor {
            CursorUse::Started => f.write_str("; a starting cursor was stored"),
            CursorUse::NotSupported => {
                f.write_str("; the source cannot say what changed, so no cursor")
            }
            _ => Ok(()),
        }
    }
}

impl fmt::Display for CompareReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "comparison: {} fetched and written, {} changed, {} sold, {} confirmed, {} expired deleted",
            self.fetched, self.changed, self.sold, self.restamped, self.deleted
        )
    }
}

impl fmt::Display for QuickReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "quick sync: {} products written, {} gone, {} stock patches, {} expired deleted, {} skipped by the source",
            self.products, self.gone, self.stock, self.deleted, self.skipped
        )?;
        if let ViewOutcome::Refused(refusal) = self.view {
            write!(
                f,
                "; the complete stock view was refused ({})",
                RefusalText(refusal)
            )?;
        }
        match self.cursor {
            CursorUse::Dropped => {
                f.write_str("; the source refused the stored cursor, which was dropped")
            }
            CursorUse::Started => f.write_str("; a starting cursor was taken"),
            _ => Ok(()),
        }
    }
}

impl fmt::Display for InfoReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "info: {} documents written", self.written)
    }
}

impl fmt::Display for InitReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let indexes: Vec<&str> = self.indexes.iter().map(IndexUid::as_str).collect();
        let written: Vec<&str> = self.written.iter().map(EnvName::as_str).collect();
        write!(
            f,
            "init: indexes {} ready; keys written to .env as {}",
            indexes.join(", "),
            written.join(" and ")
        )
    }
}

impl fmt::Display for StatusReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "products: {} in stock, {} on order, {} sold out, {} unknown",
            self.in_stock, self.on_order, self.sold_out, self.unknown
        )?;
        let skips: Vec<String> = self
            .state
            .skips
            .iter()
            .map(|(r, n)| format!("{r} {n}"))
            .collect();
        writeln!(
            f,
            "skips of the last full sync: {}",
            if skips.is_empty() {
                "none".into()
            } else {
                skips.join(", ")
            }
        )?;
        writeln!(f, "last quick sync: {}", when(self.state.last_quick))?;
        writeln!(f, "last comparison: {}", when(self.state.last_compare))?;
        write!(f, "last full sync: {}", when(self.state.last_full))
    }
}

/// A refusal in words, for a log line.
pub struct RefusalText(pub Refusal);

impl fmt::Display for RefusalText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Refusal::NothingOffered => f.write_str("the source offered nothing"),
            Refusal::TooFewOffered { offered, on_offer } => write!(
                f,
                "the source offered {offered} items against {on_offer} on offer in the index (--force overrides)"
            ),
            Refusal::TooManySold { would_sell, on_offer } => write!(
                f,
                "it would mark {would_sell} of {on_offer} items on offer sold (--force overrides)"
            ),
        }
    }
}

/// The importer of one company: its index client, its index names and how
/// long sold items stay.
pub struct Importer<'a> {
    index: &'a MeiliClient,
    names: &'a IndexNames,
    keep: KeepSold,
    /// How long a swap may take to be seen; `TASK_WAIT` but in tests.
    swap_wait: Duration,
}

impl<'a> Importer<'a> {
    pub fn new(index: &'a MeiliClient, names: &'a IndexNames, keep: KeepSold) -> Self {
        Self {
            index,
            names,
            keep,
            swap_wait: TASK_WAIT,
        }
    }

    /// Creates the indexes, applies their settings, makes the search key and
    /// the import key, and appends both to the `.env` at `env_path` as
    /// `search_env` and `import_env`. `self` must hold the master key.
    ///
    /// Refused, before anything is sent, when either variable already has a
    /// value in the environment or the file: a key in it is never replaced,
    /// and a key made and then not stored would be lost. An index that
    /// exists already is left as it is.
    pub async fn init(
        &self,
        env_path: &Path,
        secrets: &Secrets,
        search_env: &EnvName,
        import_env: &EnvName,
    ) -> Result<InitReport, DatastoreError> {
        for name in [search_env, import_env] {
            if secrets.is_set(name) {
                return Err(DatastoreError::File {
                    path: env_path.display().to_string(),
                    reason: format!(
                        "{name} is already set (in the environment or this file), and init never replaces a key"
                    ),
                });
            }
        }
        let n = self.names;
        for index in [&n.products, &n.info, &n.sync] {
            self.create(index).await?;
        }
        self.settings(&n.products, &IndexSettings::PRODUCTS).await?;
        self.settings(&n.info, &IndexSettings::INFO).await?;
        let prefix = n.prefix.as_str();
        let search = self
            .index
            .create_key(
                &format!("{prefix} search"),
                &[KeyAction::Search],
                &[
                    IndexPattern::exact(&n.products),
                    IndexPattern::exact(&n.info),
                ],
            )
            .await?;
        let import = self
            .index
            .create_key(
                &format!("{prefix} import"),
                &[
                    KeyAction::Documents,
                    KeyAction::Indexes,
                    KeyAction::Settings,
                    KeyAction::Swap,
                    KeyAction::Tasks,
                ],
                // Exact names, not `<prefix>_*`: a pattern would also match
                // the indexes of a company whose prefix is this one and more.
                &[
                    IndexPattern::exact(&n.products),
                    IndexPattern::exact(&n.products_next),
                    IndexPattern::exact(&n.info),
                    IndexPattern::exact(&n.info_next),
                    IndexPattern::exact(&n.sync),
                ],
            )
            .await?;
        append_env(
            env_path,
            &[(search_env, &search.key), (import_env, &import.key)],
        )?;
        Ok(InitReport {
            indexes: vec![n.products.clone(), n.info.clone(), n.sync.clone()],
            written: vec![search_env.clone(), import_env.clone()],
        })
    }

    /// One full sync (section 2, layer 1), in the step's order: delete a
    /// leftover `_products_next`; take a starting cursor if none is stored;
    /// create `_products_next` with its settings; read every page, then the
    /// listing, then the ids the merge still wants; write; wait; check the
    /// guard; swap; see the swap happen; delete the old index; store the state.
    ///
    /// A refused guard leaves `_products_next` for the next run to delete,
    /// and the live index and the state untouched.
    pub async fn full_sync(
        &self,
        source: &dyn ShopSource,
        now: UnixSeconds,
        force: Force,
    ) -> Result<Outcome<FullReport>, DatastoreError> {
        let n = self.names;
        let mut state = self.read_state().await?;
        let leftover = self.drop_index(&n.products_next).await?;
        let (started, cursor) = match state.cursor {
            Some(_) => (None, CursorUse::Kept),
            None => match source.changes(None, now).await {
                Ok(changes) => (Some(changes.cursor), CursorUse::Started),
                Err(DatastoreError::NotSupported { .. }) => (None, CursorUse::NotSupported),
                Err(e) => return Err(e),
            },
        };
        self.create_next(&n.products_next).await?;
        // The marker of the swap: a task of this run's `_next`, waited to
        // success, that reads under the live name once the swap has happened.
        let marker = self
            .settings(&n.products_next, &IndexSettings::PRODUCTS)
            .await?;

        let mut export = Vec::new();
        let mut skipped: Vec<Skipped> = Vec::new();
        let mut token = None;
        loop {
            let page = source.products_page(token.as_ref(), now).await?;
            export.extend(page.products);
            skipped.extend(page.skipped);
            match page.next {
                Some(next) => token = Some(next),
                None => break,
            }
        }
        let listing = source.on_offer().await?;
        let old: Vec<Product> = self.read_all(&n.products, &[]).await?;
        let mut merged = merge(&old, export.clone(), &listing, now, self.keep)?;
        if !merged.to_fetch.is_empty() {
            let page = source.products(&merged.to_fetch, now).await?;
            export.extend(page.products);
            skipped.extend(page.skipped);
            merged = merge(&old, export.clone(), &listing, now, self.keep)?;
        }
        let offered = offered_by_source(&export, &listing);

        self.write(&n.products_next, &merged.documents).await?;
        // The guard weighs what the source itself returned on offer, not the
        // merged count, which old records carried over for ids the export
        // missed would inflate.
        let guard = swap_guard(offered, merged.counts.old_on_offer, force);
        if let Verdict::Refuse(refusal) = guard {
            return Ok(Outcome::Refused(refusal));
        }
        let swap = self
            .index
            .swap_indexes(&n.products, &n.products_next)
            .await?;
        self.confirm_swap(swap, marker, &n.products, &n.products_next)
            .await?;
        self.drop_index(&n.products_next).await?;

        state.last_full = Some(now);
        state.skipped_ids = skipped.iter().filter_map(|s| s.id.clone()).collect();
        state.skips = BTreeMap::new();
        for skip in &skipped {
            *state.skips.entry(reason_label(skip.reason)).or_default() += 1;
        }
        if let Some(cursor) = started {
            state.cursor = Some(cursor);
        }
        self.store_state(state).await?;
        Ok(Outcome::Done(FullReport {
            counts: merged.counts,
            offered,
            written: merged.documents.len(),
            skipped: skipped.len(),
            leftover,
            cursor,
        }))
    }

    /// One comparison (section 2, layer 2). Writes, each waited for: the
    /// products fetched in full, then the stock patches, then the deletion
    /// of expired sold items by id, then the state. A refused comparison
    /// writes nothing at all, the state included.
    pub async fn compare(
        &self,
        source: &dyn ShopSource,
        now: UnixSeconds,
        force: Force,
    ) -> Result<Outcome<CompareReport>, DatastoreError> {
        let n = self.names;
        let mut state = self.read_state().await?;
        let index = IndexState::new(
            self.read_all::<IndexedStock>(&n.products, &STATE_FIELDS)
                .await?,
        );
        let listing = source.on_offer().await?;
        let skipped: BTreeSet<ProductId> = state.skipped_ids.iter().cloned().collect();
        let diff = match compare(&index, &listing, &skipped, now, self.keep, force) {
            Comparison::Refused(refusal) => return Ok(Outcome::Refused(refusal)),
            Comparison::Apply(diff) => diff,
        };
        let fetched = if diff.to_fetch.is_empty() {
            Vec::new()
        } else {
            source.products(&diff.to_fetch, now).await?.products
        };
        self.write(&n.products, &fetched).await?;
        let patches: Vec<StockPatch> = diff
            .changes
            .iter()
            .chain(&diff.sold)
            .chain(&diff.restamps)
            .cloned()
            .collect();
        self.patch(&n.products, &patches).await?;
        self.delete(&n.products, &diff.expired).await?;
        state.last_compare = Some(now);
        self.store_state(state).await?;
        Ok(Outcome::Done(CompareReport {
            fetched: fetched.len(),
            changed: diff.changes.len(),
            sold: diff.sold.len(),
            restamped: diff.restamps.len(),
            deleted: diff.expired.len(),
        }))
    }

    /// One quick sync (section 2, layer 3). With no cursor stored the source
    /// is asked for a starting one, and its complete view is applied. A
    /// cursor the source refuses is dropped and the source asked again with
    /// none. Writes, each waited for: products, gone, stock, the deletion of
    /// expired sold items by id, and last the state with the new cursor.
    pub async fn quick(
        &self,
        source: &dyn ShopSource,
        now: UnixSeconds,
    ) -> Result<Outcome<QuickReport>, DatastoreError> {
        let n = self.names;
        let mut state = self.read_state().await?;
        let stored = state.cursor.take();
        let (answer, cursor) = match source.changes(stored.as_ref(), now).await {
            Err(DatastoreError::BadCursor) if stored.is_some() => {
                (source.changes(None, now).await, CursorUse::Dropped)
            }
            answer if stored.is_some() => (answer, CursorUse::Continued),
            answer => (answer, CursorUse::Started),
        };
        let changes = match answer {
            Ok(changes) => changes,
            Err(DatastoreError::NotSupported { what }) => {
                return Ok(Outcome::NotSupported { what })
            }
            Err(e) => return Err(e),
        };
        let index = IndexState::new(
            self.read_all::<IndexedStock>(&n.products, &STATE_FIELDS)
                .await?,
        );
        let writes = quick(&index, changes, now, self.keep);
        self.write(&n.products, &writes.products).await?;
        self.patch(&n.products, &writes.gone).await?;
        self.patch(&n.products, &writes.stock).await?;
        self.delete(&n.products, &writes.expired).await?;
        state.cursor = Some(writes.cursor);
        state.last_quick = Some(now);
        self.store_state(state).await?;
        Ok(Outcome::Done(QuickReport {
            products: writes.products.len(),
            gone: writes.gone.len(),
            stock: writes.stock.len(),
            view: writes.view,
            deleted: writes.expired.len(),
            skipped: writes.skipped.len(),
            cursor,
        }))
    }

    /// Replaces the info index with `docs`, through `<prefix>_info_next` and a
    /// swap, so that a document whose file was removed is gone too. No
    /// documents at all is refused: an empty folder would empty the index.
    pub async fn sync_info(&self, docs: &[InfoDoc]) -> Result<Outcome<InfoReport>, DatastoreError> {
        if docs.is_empty() {
            return Ok(Outcome::Refused(Refusal::NothingOffered));
        }
        let n = self.names;
        let leftover = self.drop_index(&n.info_next).await?;
        self.create_next(&n.info_next).await?;
        let marker = self.settings(&n.info_next, &IndexSettings::INFO).await?;
        self.write(&n.info_next, docs).await?;
        let swap = self.index.swap_indexes(&n.info, &n.info_next).await?;
        self.confirm_swap(swap, marker, &n.info, &n.info_next)
            .await?;
        self.drop_index(&n.info_next).await?;
        Ok(Outcome::Done(InfoReport {
            written: docs.len(),
            leftover,
        }))
    }

    /// Counts by availability and the importer's state.
    pub async fn status(&self) -> Result<StatusReport, DatastoreError> {
        let p = &self.names.products;
        let count = |value: &'static str| async move {
            self.index
                .count(p, &Filter::new().is("availability", value))
                .await
        };
        Ok(StatusReport {
            in_stock: count("in_stock").await?,
            on_order: count("on_order").await?,
            sold_out: count("sold_out").await?,
            unknown: count("unknown").await?,
            state: self.read_state().await?,
        })
    }

    /// The importer's state document alone (empty when none is stored):
    /// what `watch` seeds its schedule from.
    pub async fn state(&self) -> Result<SyncState, DatastoreError> {
        self.read_state().await
    }

    /// Every document of `index`, read a page at a time. A document that does
    /// not read as a `T` fails the read.
    async fn read_all<T: DeserializeOwned>(
        &self,
        index: &IndexUid,
        fields: &[&'static str],
    ) -> Result<Vec<T>, DatastoreError> {
        let mut all = Vec::new();
        let mut offset: u64 = 0;
        loop {
            let page = self
                .index
                .fetch_documents::<T>(index, &Filter::new(), fields, offset, READ_PAGE)
                .await?;
            if page.skipped > 0 {
                return Err(DatastoreError::Invalid {
                    field: "index state",
                    reason: format!(
                        "{} documents of {} do not read, and a decision over the rest would miss them",
                        page.skipped,
                        index.as_str()
                    ),
                });
            }
            let read = page.documents.len() as u64;
            all.extend(page.documents);
            offset += read;
            if offset >= page.total {
                return Ok(all);
            }
            if read == 0 {
                return Err(DatastoreError::Unavailable {
                    reason: format!(
                        "{} reports {} documents and returned none past {offset}",
                        index.as_str(),
                        page.total
                    ),
                });
            }
        }
    }

    async fn read_state(&self) -> Result<SyncState, DatastoreError> {
        let docs: Vec<StateDoc> = self.read_all(&self.names.sync, &[]).await?;
        Ok(docs
            .into_iter()
            .find(|d| d.id == STATE_ID)
            .map(|d| d.state)
            .unwrap_or_default())
    }

    async fn store_state(&self, state: SyncState) -> Result<(), DatastoreError> {
        let doc = StateDoc {
            id: STATE_ID.into(),
            state,
        };
        self.write(&self.names.sync, std::slice::from_ref(&doc))
            .await
    }

    async fn write<T: Serialize + Sync>(
        &self,
        index: &IndexUid,
        documents: &[T],
    ) -> Result<(), DatastoreError> {
        if documents.is_empty() {
            return Ok(());
        }
        let tasks = self.index.add_documents(index, documents).await?;
        self.index.wait_all(&tasks, TASK_WAIT).await
    }

    async fn patch(&self, index: &IndexUid, patches: &[StockPatch]) -> Result<(), DatastoreError> {
        if patches.is_empty() {
            return Ok(());
        }
        let tasks = self.index.update_stock(index, patches).await?;
        self.index.wait_all(&tasks, TASK_WAIT).await
    }

    async fn delete(&self, index: &IndexUid, ids: &[ProductId]) -> Result<(), DatastoreError> {
        let tasks = self.index.delete_documents(index, ids).await?;
        self.index.wait_all(&tasks, TASK_WAIT).await
    }

    async fn settings(
        &self,
        index: &IndexUid,
        settings: &IndexSettings,
    ) -> Result<TaskUid, DatastoreError> {
        let task = self.index.update_settings(index, settings).await?;
        self.index.wait_task(task, TASK_WAIT).await?;
        Ok(task)
    }

    /// Waits until the swap of `live` and `next` has happened, seen through
    /// `marker`, a task of `next` that already succeeded: a swap moves the
    /// finished tasks with the data, so `marker` reads as `live` once it is
    /// done, and stays `next` when the swap failed. The swap task itself is
    /// never read: a key scoped to index names gets 404 for a task that
    /// belongs to no index. Nor is a later task of `next` waited for in its
    /// place, since the service may batch it with earlier ones.
    ///
    /// Not seen in time is `SwapUnconfirmed`, and the caller deletes nothing
    /// and stores nothing; a failed read is an error the same way.
    async fn confirm_swap(
        &self,
        swap: TaskUid,
        marker: TaskUid,
        live: &IndexUid,
        next: &IndexUid,
    ) -> Result<(), DatastoreError> {
        let started = tokio::time::Instant::now();
        let mut pause = POLL_FIRST;
        loop {
            match self.index.task_index(marker).await? {
                Some(index) if index == *live => return Ok(()),
                Some(index) if index == *next => {}
                other => {
                    return Err(DatastoreError::Unavailable {
                        reason: format!(
                            "task {} of {} reads as filed under {:?}",
                            marker.get(),
                            next.as_str(),
                            other.as_ref().map(IndexUid::as_str)
                        ),
                    })
                }
            }
            if started.elapsed() >= self.swap_wait {
                return Err(DatastoreError::SwapUnconfirmed {
                    task: swap.get(),
                    index: live.as_str().to_string(),
                });
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(POLL_MAX);
        }
    }

    /// Creates a `_next` index right after `drop_index` deleted it. That it
    /// exists already is the `TaskFailed` with code `index_already_exists`:
    /// directly after a confirmed deletion it means another writer is building
    /// in the same index, and going on would mix two builds and swap the mix in.
    async fn create_next(&self, index: &IndexUid) -> Result<(), DatastoreError> {
        let task = self.index.create_index(index).await?;
        self.index.wait_task(task, TASK_WAIT).await
    }

    /// Creates an index; one that exists already is no error.
    async fn create(&self, index: &IndexUid) -> Result<(), DatastoreError> {
        let task = self.index.create_index(index).await?;
        match self.index.wait_task(task, TASK_WAIT).await {
            Err(DatastoreError::TaskFailed { code, .. }) if code == "index_already_exists" => {
                Ok(())
            }
            other => other,
        }
    }

    /// Deletes an index; one that does not exist is no error.
    async fn drop_index(&self, index: &IndexUid) -> Result<Leftover, DatastoreError> {
        let task = match self.index.delete_index(index).await {
            Ok(task) => task,
            Err(DatastoreError::MissingIndex { .. }) => return Ok(Leftover::NoneFound),
            Err(e) => return Err(e),
        };
        match self.index.wait_task(task, TASK_WAIT).await {
            Ok(()) => Ok(Leftover::Deleted),
            Err(DatastoreError::TaskFailed { code, .. }) if code == "index_not_found" => {
                Ok(Leftover::NoneFound)
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
pub(super) mod tests;
