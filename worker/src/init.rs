use clap::Parser;

use color_eyre::Report;

#[derive(Parser)]
#[command(author, version, about, long_about = None)]
pub struct Args {
    /// Verbosity log
    #[arg(short, long, global = true, action = clap::ArgAction::Count)]
    pub verbose: u8,

    /// Manager to fetch settings from. Without it, settings are read from the
    /// environment / `.env` (development only).
    #[arg(long, global = true, env = "MANAGER_URL")]
    pub manager_url: Option<String>,

    /// Per-machine token from the manager, for machines that don't sign
    /// requests with their key.
    #[arg(long, global = true, env = "MANAGER_TOKEN", hide_env_values = true)]
    pub manager_token: Option<String>,

    /// Where the machine key and the last fetched settings are kept
    /// [default: <local data dir>/scanmanager/worker]
    #[arg(long, global = true, env = "SCANMANAGER_STATE_DIR")]
    pub state_dir: Option<std::path::PathBuf>,

    /// Fixed UDP port for iroh (otherwise random). Open it on a machine with
    /// a public IP so peers connect directly instead of through a relay.
    #[arg(long, global = true, env = "IROH_PORT")]
    pub iroh_port: Option<u16>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(clap::Subcommand)]
pub enum Command {
    /// Print this machine's ID (creating its key on first use), to register
    /// it with the manager: `PUT /nodes/<id> {"role":"worker"}`
    Id,
    /// Run a worker that processes jobs from the shared queue
    Work {
        /// Worker name (defaults to `scanmanager-worker-<host>-<random>`)
        #[arg(long)]
        name: Option<String>,

        /// Jobs this worker runs at the same time. Keep it low so jobs
        /// spread over all workers instead of piling onto the first one.
        #[arg(long, env = "WORKER_CONCURRENCY", default_value_t = 1)]
        concurrency: usize,
    },
}

const VERBOSE_LEVELS: &[&str] = &["info", "debug", "trace"];

macro_rules! pkg_name {
    () => {
        env!("CARGO_PKG_NAME").replace('-', "_")
    };
}

pub fn initialize() -> Result<Args, Report> {
    use tracing_error::ErrorLayer;
    use tracing_subscriber::prelude::*;
    use tracing_subscriber::{EnvFilter, fmt};

    color_eyre::install()?;

    dotenvy::dotenv().ok();

    let args = Args::parse();

    let crate_level = args
        .verbose
        .min(VERBOSE_LEVELS.len() as u8)
        .checked_sub(1)
        .map(|i| VERBOSE_LEVELS[i as usize])
        .unwrap_or("warn");

    // Try to build from RUST_LOG, or fall back to a base "warn"
    let env_filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("warn"))
        .add_directive(format!("{}={}", pkg_name!(), crate_level).parse().unwrap());

    let fmt_layer = fmt::layer()
        .with_writer(std::io::stderr)
        .with_level(true)
        .with_thread_ids(args.verbose > 1)
        .with_thread_names(args.verbose > 2);

    tracing_subscriber::registry()
        .with(fmt_layer)
        .with(env_filter)
        .with(ErrorLayer::default())
        .init();

    Ok(args)
}
