use opendal::layers::RetryLayer;
use std::sync::LazyLock;

use crate::storage::Storage;

fn storage_from_env(prefix: &str) -> Storage {
    Storage::from_env_prefixed(prefix)
        .unwrap_or_else(|e| panic!("Failed to initialize {prefix}: {e} (set {prefix}_URI)"))
        .layer(RetryLayer::new())
}

/// Shared working storage for files moving between pipeline steps. Must be
/// reachable by every worker (S3/R2 in production), since each step can run
/// on a different worker.
pub static APP_STORAGE: LazyLock<Storage> = LazyLock::new(|| storage_from_env("APP_STORAGE"));

/// Long-term storage for archival copies (lossless TIFF / AVIF).
pub static ARCHIVE_STORAGE: LazyLock<Storage> =
    LazyLock::new(|| storage_from_env("ARCHIVE_STORAGE"));
