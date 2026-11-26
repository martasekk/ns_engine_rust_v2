/// Everything this crate can refuse or fail at. One enum for the crate, mapped
/// at its boundary; later steps add the index and shop failures beside this.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DatastoreError {
    /// A document that breaks the contract: which field, and what is wrong.
    #[error("{field}: {reason}")]
    Invalid { field: &'static str, reason: String },
}
