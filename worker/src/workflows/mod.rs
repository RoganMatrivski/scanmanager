pub mod filedata;
pub use filedata::FileData;

pub mod ingest;
pub mod paperless;
pub mod prepare;

use apalis::prelude::*;
use apalis_workflow::SteppedFlow;
use scanmanager_core::ingest::Queue;

/// Wraps an error that retrying can't fix (an image that can't be decoded,
/// a malformed ticket, a document Paperless rejects). apalis then ends the
/// job at once as `Killed` instead of retrying, and the client moves the
/// file to `failed/`. Everything else (network, storage, timeouts) is left
/// as a normal error: apalis retries it and the client queues it again.
pub fn fatal(error: impl Into<BoxDynError>) -> BoxDynError {
    let error = error.into();
    tracing::error!("Giving up on this file: {error}");
    Box::new(AbortError::new(error))
}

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

pub async fn run_worker(queue: Queue, name: String, concurrency: usize) -> eyre::Result<()> {
    let workflow = SteppedFlow::new("scanmanager")
        .and_then(ingest::fetch)
        .and_then(prepare::prepare)
        .and_then(paperless::paperless)
        .and_then(ingest::release)
        .and_then(finish);

    // Without a limit a worker takes every job it can fetch, so one worker
    // ends up with the whole backlog while the others sit idle.
    WorkerBuilder::new(name)
        .backend(queue)
        .concurrency(concurrency)
        .on_event(|_ctx, ev| tracing::debug!("Event: {ev:?}"))
        .build(workflow)
        .run()
        .await?;
    Ok(())
}
