pub mod filedata;
pub use filedata::FileData;

pub mod paperless;
pub mod prepare;

use std::path::Path;

use apalis::prelude::*;
use apalis_redis::RedisStorage;
use apalis_workflow::{SteppedFlow, WorkflowSink};

pub type Storage = RedisStorage<FileData>;

/// Connects to the shared queue, using the queue config from `core`.
pub async fn connect(redis_url: &str) -> eyre::Result<Storage> {
    let conn = apalis_redis::connect(redis_url).await?;
    Ok(RedisStorage::new(conn).with_config(scanmanager_core::redis_config()))
}

/// Last step: drop the working file (and Paperless marker) from `APP_STORAGE`.
async fn finish(file: FileData) -> Result<FileData, BoxDynError> {
    crate::statics::APP_STORAGE
        .delete(&paperless::marker_key(&file))
        .await?;
    file.delete().await?;
    tracing::info!(name = %file.name, "Workflow finished");
    Ok(file)
}

pub async fn run_worker(storage: Storage, name: String) -> eyre::Result<()> {
    let workflow = SteppedFlow::new("scanmanager")
        .and_then(prepare::prepare)
        .and_then(paperless::paperless)
        .and_then(finish);

    WorkerBuilder::new(name)
        .backend(storage)
        .on_event(|_ctx, ev| tracing::debug!("Event: {ev:?}"))
        .build(workflow)
        .run()
        .await?;
    Ok(())
}

/// Uploads a local file (original bytes, original name) and starts a workflow
/// for it. Dev stand-in for the client until iroh ingest exists.
pub async fn enqueue_file(storage: &mut Storage, path: &Path) -> eyre::Result<FileData> {
    let bytes = tokio::fs::read(path).await?;
    let file = FileData::upload(bytes, path).await?;
    storage.push_start(file.clone()).await?;
    Ok(file)
}
