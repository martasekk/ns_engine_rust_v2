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
}
