//! Backend-agnostic object storage on top of OpenDAL, configured from one URI.
//!
//! The URI scheme picks the backend; everything else is backend config:
//!
//! ```text
//! s3://bucket/root?region=us-east-1
//! s3://bucket?endpoint=http://localhost:9000&region=us-east-1 (MinIO)
//! s3://bucket/tmp?endpoint=https://s3.us-west-004.backblazeb2.com&region=us-west-004 (Backblaze B2)
//! gcs://bucket/root
//! b2://bucket/root?bucket_id=<id>                              (Backblaze native; keys via STORAGE_OPT_*)
//! azblob://container/root?account_name=acct&endpoint=https://acct.blob.core.windows.net
//! fs:///var/data
//! memory:///                                                  (tests)
//! ```
//!
//! - host  -> bucket / container
//! - path  -> root (all keys are relative to it)
//! - query -> any option the backend supports. Some are mandatory: azblob needs
//!            `endpoint` (verified: building fails with "endpoint is empty" without it).
//!
//! Extra options (e.g. secrets) can come from `<PREFIX>_OPT_<NAME>` env vars when
//! using `from_env_prefixed`: `APP_STORAGE_OPT_ACCESS_KEY_ID=...` becomes the
//! option `access_key_id`, and overrides the same key in the URI. Each store has
//! its own prefix (`APP_STORAGE`, `ARCHIVE_STORAGE`, ...); `from_env` uses `STORAGE`.
//!
//! Credentials are best kept out of the URI: OpenDAL loads them from each
//! provider's standard environment/credential chain (AWS_*, GOOGLE_APPLICATION_CREDENTIALS,
//! AZURE_*, ...). Extra options can also be appended to the query string.

// General-purpose storage API: not every method is used by the pipeline yet.
#![allow(dead_code)]

use std::time::Duration;

use opendal::{Buffer, Error, ErrorKind, Operator, Result};
use tokio::io::{AsyncRead, AsyncReadExt};

const DEFAULT_PRESIGN_SECS: u64 = 3600;
const DEFAULT_ENV_PREFIX: &str = "STORAGE";

#[derive(Clone)]
pub struct Storage {
    op: Operator,
}

impl Storage {
    /// Build from any supported URI, e.g. `s3://bucket/root?region=us-east-1`.
    pub fn from_uri(uri: &str) -> Result<Self> {
        Ok(Self {
            op: Operator::from_uri(uri)?,
        })
    }

    /// Wrap an already-built `Operator`, for custom needs: typed builders
    /// (`Operator::new(services::S3::default()...)`), layers (retry, logging,
    /// metrics), or any setup that URIs can't express. In opendal 0.59,
    /// `Operator::new(..)?` and `Operator::from_uri(..)?` both give an `Operator`
    /// directly (no `.finish()`).
    pub fn from_op(op: Operator) -> Self {
        Self { op }
    }

    /// Borrow the underlying operator, e.g. to use OpenDAL features not wrapped here.
    pub fn operator(&self) -> &Operator {
        &self.op
    }

    /// Build from a URI plus extra options. Extra options override the same
    /// keys given in the URI.
    pub fn from_uri_with(uri: &str, opts: Vec<(String, String)>) -> Result<Self> {
        Ok(Self {
            op: Operator::from_uri((uri, opts))?,
        })
    }

    /// Build from `STORAGE_URI`, plus any `STORAGE_OPT_<NAME>` variables as extra
    /// options (name lowercased), so secrets can stay out of the URI.
    pub fn from_env() -> Result<Self> {
        Self::from_env_prefixed(DEFAULT_ENV_PREFIX)
    }

    /// Build from `<prefix>_URI` plus any `<prefix>_OPT_<NAME>` variables,
    /// e.g. `from_env_prefixed("ARCHIVE_STORAGE")` reads `ARCHIVE_STORAGE_URI`.
    pub fn from_env_prefixed(prefix: &str) -> Result<Self> {
        Self::from_vars(prefix, std::env::vars())
    }

    /// Same as [`from_env_prefixed`](Self::from_env_prefixed) but reads from any
    /// `(key, value)` source instead of the process environment (handy for tests,
    /// or for config fetched from the manager).
    pub fn from_vars(
        prefix: &str,
        vars: impl IntoIterator<Item = (String, String)>,
    ) -> Result<Self> {
        let uri_key = format!("{prefix}_URI");
        let opt_prefix = format!("{prefix}_OPT_");
        let mut uri = None;
        let mut opts = Vec::new();
        for (k, v) in vars {
            if k == uri_key {
                uri = Some(v);
            } else if let Some(name) = k.strip_prefix(&opt_prefix).filter(|n| !n.is_empty()) {
                opts.push((name.to_lowercase(), v));
            }
        }
        let uri = uri
            .ok_or_else(|| Error::new(ErrorKind::ConfigInvalid, format!("{uri_key} is not set")))?;
        Self::from_uri_with(&uri, opts)
    }

    /// Add an OpenDAL layer (retry, logging, ...) to an already-built storage.
    pub fn layer<L: opendal::raw::Layer>(self, layer: L) -> Self {
        Self {
            op: self.op.layer(layer),
        }
    }

    /// Which backend is in use, e.g. "s3", "gcs", "azblob".
    pub fn scheme(&self) -> String {
        self.op.info().scheme().to_string()
    }

    /// Put an object. `body` can be `Vec<u8>`, `Bytes`, `String`, `&'static str`, ...
    pub async fn create(
        &self,
        key: &str,
        body: impl Into<Buffer>,
        content_type: Option<&str>,
    ) -> Result<()> {
        let mut w = self.op.write_with(key, body);
        if let Some(ct) = content_type {
            w = w.content_type(ct);
        }
        w.await?;
        Ok(())
    }

    /// Stream an async reader (e.g. `tokio::fs::File`) into an object in chunks,
    /// without loading it all into memory.
    pub async fn create_from_reader<R: AsyncRead + Unpin>(
        &self,
        key: &str,
        mut reader: R,
        content_type: Option<&str>,
    ) -> Result<()> {
        let mut w = self.op.writer_with(key);
        if let Some(ct) = content_type {
            w = w.content_type(ct);
        }
        let mut w = w.await?;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let n = reader
                .read(&mut buf)
                .await
                .map_err(|e| Error::new(ErrorKind::Unexpected, "read source").set_source(e))?;
            if n == 0 {
                break;
            }
            w.write(buf[..n].to_vec()).await?;
        }
        w.close().await?;
        Ok(())
    }

    pub async fn read(&self, key: &str) -> Result<Vec<u8>> {
        Ok(self.op.read(key).await?.to_vec())
    }

    pub async fn exists(&self, key: &str) -> Result<bool> {
        self.op.exists(key).await
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        self.op.delete(key).await
    }

    /// List all object keys under `prefix` (recursive, files only).
    /// Use a directory-style prefix such as `"images/"`.
    pub async fn list(&self, prefix: Option<&str>) -> Result<Vec<String>> {
        let prefix = prefix.filter(|p| !p.is_empty()).unwrap_or("/");
        let entries = self.op.list_with(prefix).recursive(true).await?;
        Ok(entries
            .into_iter()
            .filter(|e| e.metadata().is_file())
            .map(|e| e.path().to_string())
            .collect())
    }

    /// Presigned GET URL (default 1 hour).
    ///
    /// Only backends with presign support (S3, GCS, Azure Blob, ...) can do
    /// this. Others (fs, memory) return `ErrorKind::Unsupported`.
    pub async fn presigned_url(&self, key: &str, expires_in: Option<Duration>) -> Result<String> {
        let expires = expires_in.unwrap_or(Duration::from_secs(DEFAULT_PRESIGN_SECS));
        let req = self.op.presign_read(key, expires).await?;
        Ok(req.uri().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multiple_schemes() {
        for uri in [
            "s3://bucket/root?region=us-east-1&endpoint=http://localhost:9000",
            "gcs://bucket/root",
            "azblob://container/root?account_name=acct&endpoint=https://acct.blob.core.windows.net",
            "b2://bucket/root?bucket_id=abc&application_key_id=id&application_key=key",
            "memory:///",
        ] {
            assert!(Storage::from_uri(uri).is_ok(), "failed: {uri}");
        }
    }

    #[test]
    fn b2_keys_from_extra_options() {
        // keys missing -> build fails
        assert!(Storage::from_uri("b2://bucket/root?bucket_id=abc").is_err());
        // keys supplied as extra options -> builds
        let opts = vec![
            ("application_key_id".to_string(), "id".to_string()),
            ("application_key".to_string(), "key".to_string()),
        ];
        assert!(Storage::from_uri_with("b2://bucket/root?bucket_id=abc", opts).is_ok());
    }

    #[test]
    fn from_vars_reads_opt_vars() {
        let vars = [
            ("STORAGE_URI", "b2://bucket/root?bucket_id=abc"),
            ("STORAGE_OPT_APPLICATION_KEY_ID", "id"),
            ("STORAGE_OPT_APPLICATION_KEY", "key"),
            ("UNRELATED", "x"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        assert!(Storage::from_vars("STORAGE", vars.clone()).is_ok());
        assert!(Storage::from_vars("STORAGE", Vec::new()).is_err()); // STORAGE_URI missing
        assert!(Storage::from_vars("ARCHIVE_STORAGE", vars).is_err()); // other prefix ignored
    }

    #[tokio::test]
    async fn streams_file() {
        let s = Storage::from_uri("memory:///").unwrap();
        let data = vec![7u8; 1_000_000];
        s.create_from_reader("big.bin", &data[..], Some("application/octet-stream"))
            .await
            .unwrap();
        assert_eq!(s.read("big.bin").await.unwrap(), data);
    }

    #[tokio::test]
    async fn from_op_wraps_custom_operator() {
        let op = opendal::Operator::new(opendal::services::Memory::default())
            .unwrap()
            .layer(opendal::layers::LoggingLayer::default());
        let s = Storage::from_op(op);
        s.create("x.txt", "hi", None).await.unwrap();
        assert_eq!(s.read("x.txt").await.unwrap(), b"hi");
        assert!(s.operator().exists("x.txt").await.unwrap());
    }

    #[tokio::test]
    async fn layer_on_uri_storage() {
        let s = Storage::from_uri("memory:///")
            .unwrap()
            .layer(opendal::layers::LoggingLayer::default());
        s.create("y.txt", "ok", None).await.unwrap();
        assert_eq!(s.read("y.txt").await.unwrap(), b"ok");
    }

    #[tokio::test]
    async fn fs_relative_root_via_opt() {
        let dir = std::env::temp_dir().join(format!("sm-storage-{}", uuid::Uuid::new_v4()));
        let vars = [
            ("APP_STORAGE_URI".to_string(), "fs:///".to_string()),
            (
                "APP_STORAGE_OPT_ROOT".to_string(),
                dir.to_string_lossy().into_owned(),
            ),
        ];
        let s = Storage::from_vars("APP_STORAGE", vars).unwrap();
        s.create("a.txt", "x", None).await.unwrap();
        assert!(dir.join("a.txt").exists());
        assert!(s.exists("a.txt").await.unwrap());
        s.delete("a.txt").await.unwrap();
        assert!(!s.exists("a.txt").await.unwrap());
    }
}
