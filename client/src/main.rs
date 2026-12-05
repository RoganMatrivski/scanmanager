//! scanmanager-client: watches a scan folder, queues a job for every new scan,
//! serves the file to workers over iroh and moves it to `done/` once a worker
//! has stored it.

mod app;
mod jobs;
mod release;
mod store;
mod watch;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use clap::Parser;
use color_eyre::Report;
use iroh::protocol::Router;
use iroh_blobs::BlobsProtocol;
use scanmanager_core::ingest::{self, RELEASE_ALPN};
use scanmanager_core::machine::{self, Role};
use tokio::sync::Mutex;

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// Verbosity log
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    verbose: u8,

    /// Manager to fetch settings from. Without it, settings are read from the
    /// environment / `.env` (development only).
    #[arg(long, global = true, env = "MANAGER_URL")]
    manager_url: Option<String>,

    /// Per-machine token from the manager, for machines that don't sign
    /// requests with their key.
    #[arg(long, global = true, env = "MANAGER_TOKEN", hide_env_values = true)]
    manager_token: Option<String>,

    /// Where the machine key, the last settings, the blob store and the job
    /// list are kept [default: <local data dir>/scanmanager/client]
    #[arg(long, global = true, env = "SCANMANAGER_STATE_DIR")]
    state_dir: Option<PathBuf>,

    /// Fixed UDP port for iroh (otherwise random). Open it on a machine with
    /// a public IP so peers connect directly instead of through a relay.
    #[arg(long, global = true, env = "IROH_PORT")]
    iroh_port: Option<u16>,

    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// Print this machine's ID (creating its key on first use), to register
    /// it with the manager: `PUT /nodes/<id> {"role":"client"}`
    Id,
    /// Watch the scan folder and serve files to workers
    Run(RunArgs),
}

#[derive(clap::Args)]
struct RunArgs {
    /// Folder the scanner saves into
    #[arg(long, env = "WATCH_DIR")]
    watch_dir: PathBuf,

    /// Where files go once a worker has stored them [default: <watch dir>/done]
    #[arg(long, env = "DONE_DIR")]
    done_dir: Option<PathBuf>,

    /// Where files go when they keep failing [default: <watch dir>/failed]
    #[arg(long, env = "FAILED_DIR")]
    failed_dir: Option<PathBuf>,

    /// Poll the folder instead of using file system events. Needed for mounts
    /// that don't report changes (Docker Desktop bind mounts, SMB/NFS shares).
    #[arg(long, env = "WATCH_POLL")]
    poll: bool,

    /// A file counts as finished once it hasn't changed for this long
    #[arg(long, env = "SETTLE_SECS", default_value_t = 3)]
    settle_secs: u64,

    /// Wait before re-queueing a file whose job died; doubles each time
    #[arg(long, env = "RETRY_BASE_SECS", default_value_t = 300)]
    retry_base_secs: u64,

    /// Dead jobs before a file is moved to the failed folder; 0 = keep
    /// retrying forever. Files the worker can't process (e.g. a corrupt
    /// image) go to the failed folder right away either way.
    #[arg(long, env = "MAX_ROUNDS", default_value_t = 0)]
    max_rounds: u32,

    /// How often running jobs are checked
    #[arg(long, env = "CHECK_EVERY_SECS", default_value_t = 60)]
    check_every_secs: u64,
}

fn init_logging(verbose: u8) {
    use tracing_subscriber::{EnvFilter, fmt};
    let level = ["warn", "info", "debug", "trace"][verbose.min(3) as usize];
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn"))
        .add_directive(format!("scanmanager_client={level}").parse().expect("valid directive"))
        .add_directive(format!("scanmanager_core={level}").parse().expect("valid directive"));
    fmt().with_writer(std::io::stderr).with_env_filter(filter).init();
}

/// Files are moved out of the watch folder into `done/` and `failed/`, which
/// needs write access to all three. Checked at startup so a permission problem
/// shows up now, not as failed releases later.
fn check_writable(dir: &std::path::Path) -> eyre::Result<()> {
    let probe = dir.join(".scanmanager-write-test");
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&probe, b""))
        .and_then(|()| std::fs::remove_file(&probe))
        .map_err(|e| {
            eyre::eyre!(
                "can't write to {}: {e}. The client moves scans out of this folder, so it needs \
                 write access. In Docker, set PUID/PGID to the folder's owner \
                 (`stat -c '%u %g' <scan folder>` on the host).",
                dir.display()
            )
        })
}

#[tokio::main]
async fn main() -> Result<(), Report> {
    machine::install_crypto_provider();
    color_eyre::install()?;
    dotenvy::dotenv().ok();
    let args = Args::parse();
    init_logging(args.verbose);

    let state_dir = args
        .state_dir
        .clone()
        .unwrap_or_else(|| machine::default_state_dir(Role::Client));
    let key = machine::load_key(&state_dir)?;

    let run = match args.command {
        Command::Id => {
            println!("{}", key.id());
            return Ok(());
        }
        Command::Run(run) => run,
    };

    let _lock = machine::lock_state_dir(&state_dir, Role::Client)?;

    let watch_dir = std::path::absolute(&run.watch_dir)?;
    if !watch_dir.is_dir() {
        eyre::bail!("watch folder {} does not exist", watch_dir.display());
    }
    let done_dir = run.done_dir.unwrap_or_else(|| watch_dir.join("done"));
    let failed_dir = run.failed_dir.unwrap_or_else(|| watch_dir.join("failed"));
    for dir in [&watch_dir, &done_dir, &failed_dir] {
        check_writable(dir)?;
    }

    let config = machine::load_settings(
        Role::Client,
        args.manager_url.as_deref(),
        args.manager_token.clone(),
        &state_dir,
    )
    .await?;
    let queue = ingest::connect(config.require("REDIS_URL")?).await?;

    let store = store::Store::open(&state_dir.join("blobs")).await?;
    let app = Arc::new(app::App {
        id: key.id().to_string(),
        done_dir,
        failed_dir,
        watch_dir: watch_dir.clone(),
        store: store.clone(),
        jobs: Mutex::new(jobs::Jobs::load(&state_dir.join("jobs.json"))?),
        queue: Mutex::new(queue),
        policy: jobs::Policy {
            check_every: Duration::from_secs(run.check_every_secs),
            retry_base: Duration::from_secs(run.retry_base_secs),
            max_rounds: (run.max_rounds > 0).then_some(run.max_rounds),
            ..jobs::Policy::default()
        },
        unreadable: Mutex::default(),
    });

    // serve files (iroh-blobs) and release messages
    let endpoint = scanmanager_core::net::endpoint(&key, vec![], args.iroh_port).await?;
    let router = Router::builder(endpoint)
        .accept(iroh_blobs::ALPN, BlobsProtocol::new(&store.inner, None))
        .accept(RELEASE_ALPN, release::ReleaseProtocol(app.clone()))
        .spawn();
    if tokio::time::timeout(Duration::from_secs(15), router.endpoint().online())
        .await
        .is_err()
    {
        tracing::warn!("Not connected to a relay yet; workers may not reach this client until it is");
    }
    tracing::info!(id = %app.id, dir = %watch_dir.display(), poll = run.poll, "Client running");

    app.reconcile().await?;
    if let Err(e) = app.check_due().await {
        tracing::error!("Checking jobs failed: {e:#}");
    }

    let (_watcher, mut ready) = watch::spawn(watch::Options {
        dir: watch_dir,
        poll: run.poll,
        settle: Duration::from_secs(run.settle_secs),
    })?;
    let mut tick = tokio::time::interval(Duration::from_secs(15));

    loop {
        tokio::select! {
            Some(path) = ready.recv() => {
                if let Err(e) = app.on_ready(&path).await {
                    tracing::error!(file = %path.display(), "Couldn't queue scan: {e:#}");
                }
            }
            _ = tick.tick() => {
                if let Err(e) = app.check_due().await {
                    tracing::error!("Checking jobs failed: {e:#}");
                }
                if let Err(e) = app.give_up_unreadable().await {
                    tracing::error!("Moving unreadable files failed: {e:#}");
                }
            }
            _ = tokio::signal::ctrl_c() => break,
        }
    }

    tracing::info!("Shutting down");
    router.shutdown().await?;
    store.inner.shutdown().await?;
    Ok(())
}
