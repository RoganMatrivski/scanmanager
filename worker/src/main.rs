use color_eyre::Report;

mod init;
mod statics;
mod storage;
mod workflows;

mod apalistests;

// Avoid musl's default allocator due to lackluster performance
// https://nickb.dev/blog/default-musl-allocator-considered-harmful-to-performance
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tracing::instrument]
#[tokio::main]
async fn main() -> Result<(), Report> {
    init::initialize()?;
    println!("Hello, world!");

    let redis_url = std::env::var("REDIS_URL")?;
    tracing::info!("Redis URL: {}", &redis_url);

    let conn = apalis_redis::connect(redis_url).await?;
    let storage = apalis_redis::RedisStorage::new(conn);

    let storageclone = storage.clone();
    let worker_task = tokio::spawn(async move {
        tracing::info!("Starting worker");

        if let Err(e) = workflows::workflow_worker(storageclone).await {
            tracing::error!("Worker failed: {:?}", e);
        }
    });

    tracing::trace!("Sending image task");

    workflows::workflow_newtask(storage, image::open("./tmp/bilevel.jpg")?).await?;

    tracing::trace!("Waiting for task to complete");

    worker_task.await?;

    Ok(())
}
