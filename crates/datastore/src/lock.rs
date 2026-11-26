//! One writer per company (DS-5c): `watch` and every run that writes take an
//! exclusive lock on `<prefix>.datastore.lock` beside the config file.
//!
//! The lock is the operating system's (std's `File::try_lock`: `flock` on
//! Unix, `LockFileEx` on Windows), held for as long as the file stays open,
//! so the system releases it when the process ends, however it ends. The
//! file itself is never deleted: deleting it while another process opens it
//! would let two writers each hold a lock on a different file.

use crate::config::config_dir;
use crate::error::DatastoreError;
use crate::meili::IndexUid;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};

/// The lock file's name after the prefix.
pub const LOCK_SUFFIX: &str = ".datastore.lock";

/// The lock file of the company whose indexes start with `prefix`, beside
/// the config file `config`. Named by the prefix, not the tenant: two tenants
/// sharing one prefix write the same indexes and must share one lock.
pub fn lock_path(config: &Path, prefix: &IndexUid) -> PathBuf {
    config_dir(config).join(format!("{}{LOCK_SUFFIX}", prefix.as_str()))
}

/// The exclusive right to write one company's indexes. Released when this
/// is dropped or the process ends.
#[derive(Debug)]
pub struct WriterLock {
    // Held only for its lock; closing it releases the lock.
    _file: File,
    path: PathBuf,
}

impl WriterLock {
    /// Takes the lock at `path` without waiting, creating the file if it is
    /// missing. [`DatastoreError::LockHeld`] when another holds it.
    pub fn acquire(path: &Path) -> Result<Self, DatastoreError> {
        let file_error = |reason: String| DatastoreError::File {
            path: path.display().to_string(),
            reason,
        };
        // Read and write: Windows refuses to lock a file opened to append only.
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|e| file_error(format!("cannot open the lock file: {e}")))?;
        match file.try_lock() {
            Ok(()) => Ok(Self {
                _file: file,
                path: path.to_path_buf(),
            }),
            Err(TryLockError::WouldBlock) => Err(DatastoreError::LockHeld {
                path: path.display().to_string(),
            }),
            Err(TryLockError::Error(e)) => Err(file_error(format!("cannot lock: {e}"))),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_path_is_the_prefix_beside_the_config() {
        let prefix = IndexUid::parse("acme2").unwrap();
        let path = lock_path(Path::new("conf/config.toml"), &prefix);
        assert_eq!(path, Path::new("conf").join("acme2.datastore.lock"));
    }

    #[test]
    fn a_second_holder_is_refused_until_the_first_lets_go() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("acme.datastore.lock");
        let first = WriterLock::acquire(&path).unwrap();
        assert_eq!(first.path(), path);
        assert_eq!(
            WriterLock::acquire(&path).unwrap_err(),
            DatastoreError::LockHeld {
                path: path.display().to_string()
            }
        );
        drop(first);
        let again = WriterLock::acquire(&path).unwrap();
        // Another company's lock is another file.
        let other = WriterLock::acquire(&dir.path().join("other.datastore.lock")).unwrap();
        drop((again, other));
        assert!(path.exists(), "the lock file is never deleted");
    }
}
