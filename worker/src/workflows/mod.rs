pub mod filedata;
use apalis_redis::RedisStorage;
pub use filedata::FileData;

pub mod ingest;
pub mod orient;
pub mod paperless;
pub mod process;

use apalis::prelude::*;
use apalis_file_storage::JsonStorage;
use apalis_workflow::{SteppedFlow, WorkflowSink};

async fn finish(file: FileData) -> Result<FileData, BoxDynError> {
    tracing::info!(file_key = %file.file_key, "Workflow finished");
    Ok(file)
}

pub async fn workflow_worker(storage: RedisStorage<FileData>) -> eyre::Result<()> {
    let workflow = SteppedFlow::new("scanmanager")
        .and_then(orient::orient)
        .and_then(process::process)
        .and_then(finish);

    WorkerBuilder::new("scanmanager-worker")
        .backend(storage)
        .on_event(|_ctx, ev| tracing::info!("Event: {ev:?}"))
        .build(workflow)
        .run()
        .await?;
    Ok(())
}

pub async fn workflow_newtask(
    mut storage: RedisStorage<FileData>,
    image: image::DynamicImage,
) -> eyre::Result<()> {
    let data = FileData::from_image(image).await?;
    storage.push_start(data).await?;
    Ok(())
}
