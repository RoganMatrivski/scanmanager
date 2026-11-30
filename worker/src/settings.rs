//! Where the worker's settings come from.
//!
//! - With a manager URL (`--manager-url` / `MANAGER_URL`): fetched from the
//!   manager with a request signed by this machine's key, and saved to the
//!   state directory so the worker still starts while the manager is down.
//! - Without one: read from the environment (and `.env`). For local
//!   development only.

use std::path::{Path, PathBuf};

use scanmanager_core::Config;
use scanmanager_core::identity::NodeKey;
use scanmanager_core::manager::Auth;

pub const KEY_FILE: &str = "node.key";
pub const CACHE_FILE: &str = "config.json";

/// `<local data dir>/scanmanager/worker`, e.g. `%LOCALAPPDATA%\scanmanager\worker`
/// on Windows or `~/.local/share/scanmanager/worker` on Linux.
pub fn default_state_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("scanmanager")
        .join("worker")
}

pub fn load_key(state_dir: &Path) -> eyre::Result<NodeKey> {
    NodeKey::load_or_create(&state_dir.join(KEY_FILE))
}

pub async fn load(
    manager_url: Option<&str>,
    manager_token: Option<String>,
    state_dir: &Path,
) -> eyre::Result<Config> {
    let Some(url) = manager_url else {
        tracing::warn!("MANAGER_URL is not set, reading settings from the environment (development only)");
        return Ok(from_env());
    };

    let auth = match manager_token {
        // fallback for machines that use a token instead of their key
        Some(token) => Auth::NodeToken(token),
        None => Auth::Signed(load_key(state_dir)?),
    };
    let config = Config::load(url, auth, &state_dir.join(CACHE_FILE)).await?;

    if config.role != "worker" {
        eyre::bail!(
            "the manager has this machine ({}) registered as a {}, not a worker",
            config.node_id,
            config.role
        );
    }
    if !config.missing.is_empty() {
        tracing::warn!(missing = ?config.missing, "Some settings point at Cloudflare secrets that are not set on the manager");
    }
    tracing::info!(node = %config.node_id, settings = config.values.len(), "Loaded settings from the manager");
    Ok(config)
}

fn from_env() -> Config {
    Config {
        node_id: "local".into(),
        role: "worker".into(),
        name: None,
        values: std::env::vars().collect(),
        missing: vec![],
    }
}
