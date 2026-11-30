//! The client's iroh-blobs store.
//!
//! Every waiting file has a tag `pending/<file name>` pointing at its hash.
//! Tags protect blobs from garbage collection; when a file is released or
//! given up on, its tags are deleted and GC removes the stored copy.

use std::path::Path;
use std::time::Duration;

use futures::StreamExt;
use iroh_blobs::api::blobs::{AddPathOptions, ImportMode};
use iroh_blobs::store::GcConfig;
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::store::fs::options::Options;
use iroh_blobs::{BlobFormat, Hash};

const PREFIX: &str = "pending/";

#[derive(Clone, Debug)]
pub struct Store {
    pub inner: FsStore,
}

impl Store {
    pub async fn open(dir: &Path) -> eyre::Result<Self> {
        Self::open_with_gc(dir, Duration::from_secs(60)).await
    }

    pub async fn open_with_gc(dir: &Path, gc_interval: Duration) -> eyre::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let mut options = Options::new(dir);
        options.gc = Some(GcConfig {
            interval: gc_interval,
            add_protected: None,
        });
        let inner = FsStore::load_with_opts(dir.join("blobs.db"), options)
            .await
            .map_err(|e| eyre::eyre!("opening blob store in {}: {e}", dir.display()))?;
        Ok(Self { inner })
    }

    /// Copies the file into the store and tags it as pending.
    pub async fn add(&self, path: &Path, name: &str) -> eyre::Result<Hash> {
        let added = self
            .inner
            .blobs()
            .add_path_with_opts(AddPathOptions {
                path: std::path::absolute(path)?,
                format: BlobFormat::Raw,
                mode: ImportMode::Copy,
            })
            .with_named_tag(format!("{PREFIX}{name}"))
            .await?;
        Ok(added.hash)
    }

    /// Hash of the pending file with this name, if any.
    pub async fn pending_hash(&self, name: &str) -> eyre::Result<Option<Hash>> {
        Ok(self
            .inner
            .tags()
            .get(format!("{PREFIX}{name}"))
            .await?
            .map(|t| t.hash))
    }

    /// All pending files as `(file name, hash)`.
    pub async fn pending(&self) -> eyre::Result<Vec<(String, Hash)>> {
        let mut out = Vec::new();
        let mut tags = self.inner.tags().list_prefix(PREFIX).await?;
        while let Some(tag) = tags.next().await {
            let tag = tag?;
            let name = String::from_utf8_lossy(&tag.name.0);
            out.push((name[PREFIX.len()..].to_string(), tag.hash));
        }
        Ok(out)
    }

    /// Drops every pending tag pointing at `hash`; returns their file names.
    pub async fn untag(&self, hash: Hash) -> eyre::Result<Vec<String>> {
        let mut names = Vec::new();
        for (name, h) in self.pending().await? {
            if h == hash {
                self.inner.tags().delete(format!("{PREFIX}{name}")).await?;
                names.push(name);
            }
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn untagged_blobs_are_collected() {
        let dir = tempfile::tempdir().unwrap();
        // big enough to be stored as a file, not inline in the database
        let file = dir.path().join("scan.jpg");
        std::fs::write(&file, vec![7u8; 100_000]).unwrap();

        let store = Store::open_with_gc(&dir.path().join("blobs"), Duration::from_millis(500))
            .await
            .unwrap();
        let hash = store.add(&file, "scan.jpg").await.unwrap();
        assert_eq!(store.pending().await.unwrap(), vec![("scan.jpg".to_string(), hash)]);

        tokio::time::sleep(Duration::from_secs(2)).await;
        assert!(store.inner.blobs().has(hash).await.unwrap(), "tagged blob kept");

        assert_eq!(store.untag(hash).await.unwrap(), vec!["scan.jpg".to_string()]);
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert!(!store.inner.blobs().has(hash).await.unwrap(), "untagged blob collected");
    }
}
