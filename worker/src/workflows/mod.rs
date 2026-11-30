pub mod filedata;
pub use filedata::FileData;

pub mod ingest;
pub mod paperless;
pub mod prepare;

use apalis::prelude::*;
use apalis_workflow::SteppedFlow;
use scanmanager_core::ingest::Queue;

/// Last step: drop the working file (and Paperless marker) from `APP_STORAGE`.
async fn finish(file: FileData) -> Result<FileData, BoxDynError> {
    if !file.file_key.is_empty() {
        crate::statics::APP_STORAGE
            .delete(&paperless::marker_key(&file))
            .await?;
        file.delete().await?;
    }
    tracing::info!(name = %file.name, "Workflow finished");
    Ok(file)
}

pub async fn run_worker(queue: Queue, name: String) -> eyre::Result<()> {
    let workflow = SteppedFlow::new("scanmanager")
        .and_then(ingest::fetch)
        .and_then(prepare::prepare)
        .and_then(paperless::paperless)
        .and_then(ingest::release)
        .and_then(finish);

    WorkerBuilder::new(name)
        .backend(queue)
        .on_event(|_ctx, ev| tracing::debug!("Event: {ev:?}"))
        .build(workflow)
        .run()
        .await?;
    Ok(())
}
