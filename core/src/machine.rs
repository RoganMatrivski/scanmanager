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

/// Locks the state directory for as long as the returned file is kept open.
///
/// The state directory holds the machine key, which is also the machine's
/// iroh identity. Two processes with the same identity break each other's
/// connections (replies go to whichever one the relay saw last), so a second
/// process on the same directory is refused instead.
pub fn lock_state_dir(state_dir: &Path, role: Role) -> eyre::Result<std::fs::File> {
    std::fs::create_dir_all(state_dir)?;
    let path = state_dir.join("lock");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => eyre::bail!(
            "another scanmanager {role} is already running with the state directory {}. \
             Each {role} needs its own (--state-dir / SCANMANAGER_STATE_DIR, or its own \
             /data volume in Docker), because the machine key in it is its identity.",
            state_dir.display()
        ),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Selects rustls' crypto backend. Call first thing in `main`.
///
/// Two backends end up compiled in (`ring` through iroh, `aws-lc-rs` through
/// reqwest), and rustls then panics on the first TLS connection that relies on
/// the process default, e.g. Redis over `rediss://`. `ring` is the one iroh is
/// built for.
pub fn install_crypto_provider() {
    // Err only means a provider is already installed, which is fine.
    let _ = rustls::crypto::ring::default_provider().install_default();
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

    let config = Config::load(url, auth(manager_token, state_dir)?, &state_dir.join(CACHE_FILE)).await?;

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

/// A client for calls to the manager after startup, authenticated the same
/// way as [`load_settings`]. `None` without a manager URL.
pub fn manager_client(
    manager_url: Option<&str>,
    manager_token: Option<String>,
    state_dir: &Path,
) -> eyre::Result<Option<crate::Client>> {
    manager_url
        .map(|url| crate::manager::client(url, auth(manager_token, state_dir)?))
        .transpose()
}

fn auth(manager_token: Option<String>, state_dir: &Path) -> eyre::Result<Auth> {
    Ok(match manager_token {
        // fallback for machines that use a token instead of their key
        Some(token) => Auth::NodeToken(token),
        None => Auth::Signed(load_key(state_dir)?),
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_lock_on_the_same_dir_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let first = lock_state_dir(dir.path(), Role::Worker).unwrap();
        let err = lock_state_dir(dir.path(), Role::Worker).unwrap_err();
        assert!(err.to_string().contains("already running"), "{err}");
        drop(first);
        lock_state_dir(dir.path(), Role::Worker).unwrap();
    }
}
