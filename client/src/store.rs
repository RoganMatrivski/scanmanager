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
        std::fs::create_dir_all(dir)?;
        let mut options = Options::new(dir);
        options.gc = Some(GcConfig {
            interval: Duration::from_secs(60),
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
