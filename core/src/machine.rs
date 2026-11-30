//! Startup shared by every machine (workers and clients): the machine key and
//! where the settings come from.
//!
//! - With a manager URL (`--manager-url` / `MANAGER_URL`): fetched from the
//!   manager with a request signed by this machine's key, and saved to the
//!   state directory so the machine still starts while the manager is down.
//! - Without one: read from the environment (and `.env`). For local
//!   development only.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::Config;
use crate::identity::NodeKey;
use crate::manager::Auth;

pub const KEY_FILE: &str = "node.key";
pub const CACHE_FILE: &str = "config.json";

/// What a machine is registered as with the manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Worker,
    Client,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Worker => "worker",
            Role::Client => "client",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `<local data dir>/scanmanager/<role>`, e.g. `%LOCALAPPDATA%\scanmanager\worker`
/// on Windows or `~/.local/share/scanmanager/client` on Linux.
pub fn default_state_dir(role: Role) -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("scanmanager")
        .join(role.as_str())
}

pub fn load_key(state_dir: &Path) -> eyre::Result<NodeKey> {
    NodeKey::load_or_create(&state_dir.join(KEY_FILE))
}

/// Loads this machine's settings (see the module docs) and checks the manager
/// has it registered with the expected `role`.
pub async fn load_settings(
    role: Role,
    manager_url: Option<&str>,
    manager_token: Option<String>,
    state_dir: &Path,
) -> eyre::Result<Config> {
    let Some(url) = manager_url else {
        tracing::warn!(
            "MANAGER_URL is not set, reading settings from the environment (development only)"
        );
        return Ok(from_env(role));
    };

    let auth = match manager_token {
        // fallback for machines that use a token instead of their key
        Some(token) => Auth::NodeToken(token),
        None => Auth::Signed(load_key(state_dir)?),
    };
    let config = Config::load(url, auth, &state_dir.join(CACHE_FILE)).await?;

    if config.role != role.as_str() {
        eyre::bail!(
            "the manager has this machine ({}) registered as a {}, not a {role}",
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

fn from_env(role: Role) -> Config {
    Config {
        node_id: "local".into(),
        role: role.as_str().into(),
        name: None,
        values: std::env::vars().collect(),
        missing: vec![],
    }
}
