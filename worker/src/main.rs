use color_eyre::Report;

mod init;
mod statics;
mod storage;
mod workflows;

use init::Command;

// Avoid musl's default allocator due to lackluster performance
// https://nickb.dev/blog/default-musl-allocator-considered-harmful-to-performance
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> Result<(), Report> {
    let args = init::initialize()?;

    let redis_url = std::env::var("REDIS_URL")
        .map_err(|_| eyre::eyre!("REDIS_URL is not set"))?;
    let mut storage = workflows::connect(&redis_url).await?;

    match args.command {
        Command::Work { name } => {
            let name = name.unwrap_or_else(default_worker_name);
            tracing::info!(%name, queue = scanmanager_core::QUEUE, "Starting worker");
            workflows::run_worker(storage, name).await?;
        }
        Command::Enqueue { paths } => {
            for path in &paths {
                let file = workflows::enqueue_file(&mut storage, path).await?;
                println!("queued {} ({})", file.name, file.file_key);
            }
        }
    }

    Ok(())
}

/// Unique per process, so several workers can run side by side (even on one host).
fn default_worker_name() -> String {
    let host = std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".into());
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("scanmanager-worker-{}-{}", host.to_lowercase(), &id[..8])
}
