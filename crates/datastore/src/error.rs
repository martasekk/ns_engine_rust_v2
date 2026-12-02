/// Everything this crate can refuse or fail at. One enum for the crate, mapped
/// at its boundary.
///
/// The index failures are split by what a caller does next: `Auth` and
/// `MissingIndex` are set-up mistakes to report, `Unavailable` is worth a
/// retry, `Rejected` is a request this code built wrongly, and the two task
/// variants are a write that was accepted and did not happen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DatastoreError {
    /// A value that breaks the contract or a setting that makes no sense:
    /// which field, and what is wrong with it.
    #[error("{field}: {reason}")]
    Invalid { field: &'static str, reason: String },
    /// The index did not accept the key.
    #[error("the datastore refused the key ({code})")]
    Auth { code: String },
    #[error("index {index} does not exist")]
    MissingIndex { index: String },
    /// No usable answer: the network, a timeout, a server error, or an
    /// answer that is not what the protocol promises.
    #[error("the datastore is unavailable: {reason}")]
    Unavailable { reason: String },
    #[error("the datastore rejected the request (HTTP {status}, {code}): {message}")]
    Rejected {
        status: u16,
        code: String,
        message: String,
    },
    /// The write was accepted and then failed. An accepted write is not a
    /// finished one; only a task that succeeded is.
    #[error("task {task} failed ({code}): {message}")]
    TaskFailed {
        task: u64,
        code: String,
        message: String,
    },
    #[error("task {task} did not finish in time")]
    TaskTimeout { task: u64 },
    /// A swap was accepted and was not seen to happen in time: a task of the
    /// new index still read under its own name. Nothing was deleted and no
    /// state stored. `task` is the swap's, for a look-up with an admin key
    /// (the import key cannot read a swap task); `index` the live index.
    #[error("the swap of {index} (task {task}) was not confirmed in time; nothing was deleted and no state stored")]
    SwapUnconfirmed { task: u64, index: String },
    /// The shop source cannot answer this question at all. Not a failure of
    /// one call: the caller leans on what the source can answer.
    #[error("the shop source does not support {what}")]
    NotSupported { what: &'static str },
    /// A cursor or a page token this source did not write or cannot read. The
    /// caller drops it and starts again without one.
    #[error("the shop source cannot read this cursor")]
    BadCursor,
    /// The shop did not accept the key.
    #[error("the shop refused the key ({code})")]
    ShopAuth { code: String },
    /// No usable answer from the shop: the network, a timeout, a server
    /// error, or an answer that is not what its API promises. Never holds the
    /// shop's own error text, which can show server paths.
    #[error("the shop is unavailable: {reason}")]
    ShopUnavailable { reason: String },
    /// A key the configuration names is set nowhere: not in the process
    /// environment and not in the `.env` beside the configuration. Names
    /// the variable, never a value.
    #[error("the key variable {variable} is set neither in the environment nor in the .env beside the config")]
    MissingKey { variable: String },
    /// A file the importer reads or writes: which, and what went wrong. Never
    /// holds the file's content, which can be a key.
    #[error("{path}: {reason}")]
    File { path: String, reason: String },
    /// Another process holds this company's writer lock: one writer per
    /// company.
    #[error("{path}: the lock is held by another ns-datastore run for this company")]
    LockHeld { path: String },
}
