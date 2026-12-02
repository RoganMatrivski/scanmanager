//! First and last pipeline steps that talk to the client over iroh.
//!
//! - `fetch` downloads the scan from the client by hash (iroh-blobs).
//! - `release` tells the client it can let the file go. It runs after
//!   Paperless, once everything is stored.
//!
//! Before releasing, the worker writes a marker `ingest/<hash>.done` to
//! `APP_STORAGE`. If the release can't reach the client and the job dies,
//! the client queues the file again; `fetch` then sees the marker and the job
//! skips straight to `release`, so nothing is archived or uploaded twice.

use std::time::Duration;

use apalis::prelude::BoxDynError;
use iroh_blobs::Hash;
use iroh_blobs::store::mem::MemStore;
use scanmanager_core::ingest::{IngestJob, RELEASE_ALPN, RELEASE_OK};
use scanmanager_core::net::endpoint_id;
use tracing::info;

use crate::statics::{APP_STORAGE, endpoint};
use crate::workflows::{FileData, fatal};
use crate::workflows::filedata::Source;

const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
const RELEASE_TIMEOUT: Duration = Duration::from_secs(30);

fn done_marker(hash: &str) -> String {
    format!("ingest/{hash}.done")
}

pub async fn fetch(job: IngestJob) -> Result<FileData, BoxDynError> {
    let source = Source {
        client: job.client.clone(),
        hash: job.hash.clone(),
    };

    if APP_STORAGE.exists(&done_marker(&job.hash)).await? {
        info!(name = %job.name, hash = %job.hash, "Already processed, only releasing it");
        return Ok(FileData {
            file_key: String::new(),
            name: job.name,
            source: Some(source),
            already_done: true,
            archive_key: None,
        });
    }

    // a ticket that can't be read never gets better
    let hash: Hash = job.hash.parse().map_err(fatal)?;
    let client = endpoint_id(&job.client).map_err(fatal)?;

    // A fresh in-memory store per job: the bytes are copied to APP_STORAGE
    // right away and the store is dropped with them.
    let store = MemStore::new();
    tokio::time::timeout(
        FETCH_TIMEOUT,
        store.downloader(endpoint()).download(hash, Some(client)),
    )
    .await
    .map_err(|_| eyre::eyre!("timed out fetching {} from client {}", job.name, job.client))?
    .map_err(|e| eyre::eyre!("fetching {} from client {}: {e}", job.name, job.client))?;
    let bytes = store.blobs().get_bytes(hash).await?;

    let mut file = FileData::upload(bytes.to_vec(), &job.name).await?;
    file.source = Some(source);
    info!(name = %file.name, size = bytes.len(), client = %job.client, "Fetched from client");
    Ok(file)
}

pub async fn release(file: FileData) -> Result<FileData, BoxDynError> {
    let Some(source) = &file.source else {
        return Ok(file);
    };

    let marker = done_marker(&source.hash);
    if !APP_STORAGE.exists(&marker).await? {
        APP_STORAGE.create(&marker, file.name.clone(), None).await?;
    }

    let hash: Hash = source.hash.parse().map_err(fatal)?;
    let client = endpoint_id(&source.client).map_err(fatal)?;
    tokio::time::timeout(RELEASE_TIMEOUT, async {
        let conn = endpoint().connect(client, RELEASE_ALPN).await?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send.write_all(hash.as_bytes()).await?;
        send.finish()?;
        let answer = recv.read_to_end(8).await?;
        conn.close(0u32.into(), b"done");
        if answer != [RELEASE_OK] {
            eyre::bail!("client answered {answer:?}");
        }
        eyre::Ok(())
    })
    .await
    .map_err(|_| eyre::eyre!("timed out releasing {} on client {}", file.name, source.client))?
    .map_err(|e| eyre::eyre!("releasing {} on client {}: {e:#}", file.name, source.client))?;

    info!(name = %file.name, client = %source.client, "Released on client");
    Ok(file)
}
