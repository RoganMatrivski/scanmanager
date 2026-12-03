use color_eyre::Report;

mod init;
mod statics;
mod storage;
mod workflows;

use init::Command;
use scanmanager_core::machine::{self, Role};

// Avoid musl's default allocator due to lackluster performance
// https://nickb.dev/blog/default-musl-allocator-considered-harmful-to-performance
#[cfg(target_env = "musl")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> Result<(), Report> {
    machine::install_crypto_provider();
    let args = init::initialize()?;
    let state_dir = args
        .state_dir
        .clone()
        .unwrap_or_else(|| machine::default_state_dir(Role::Worker));

    if let Command::Id = args.command {
        println!("{}", machine::load_key(&state_dir)?.id());
        return Ok(());
    }

    let _lock = machine::lock_state_dir(&state_dir, Role::Worker)?;
    let config = machine::load_settings(
        Role::Worker,
        args.manager_url.as_deref(),
        args.manager_token.clone(),
        &state_dir,
    )
    .await?;
    let manager = machine::manager_client(
        args.manager_url.as_deref(),
        args.manager_token.clone(),
        &state_dir,
    )?;
    statics::init(&config, manager)?;
    workflows::paperless::check_raw_scan_field().await?;
    statics::init_endpoint(&machine::load_key(&state_dir)?, args.iroh_port).await?;

    let queue = scanmanager_core::ingest::connect(config.require("REDIS_URL")?).await?;

    match args.command {
        Command::Id => unreachable!("handled above"),
        Command::Work { name, concurrency } => {
            let name = name.unwrap_or_else(default_worker_name);
            tracing::info!(%name, concurrency, queue = scanmanager_core::QUEUE, "Starting worker");
            workflows::run_worker(queue, name, concurrency.max(1)).await?;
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
