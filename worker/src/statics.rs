use opendal::layers::RetryLayer;
use std::sync::{LazyLock, OnceLock};
use std::time::Duration;

use eyre::Context;
use scanmanager_core::Config;

use crate::storage::Storage;

/// Everything the workflow steps need from the settings, built once at
/// startup by [`init`].
struct Statics {
    app_storage: Storage,
    archive_storage: Storage,
    paperless: Option<Paperless>,
    manager: Option<scanmanager_core::Client>,
}

/// Paperless-ngx connection. `None` when `PAPERLESS_URL` isn't set.
#[derive(Clone)]
pub struct Paperless {
    pub url: String,
    pub api_key: Option<String>,
    /// How long to wait for Paperless to finish a document
    /// (`PAPERLESS_TIMEOUT_SECS`, default 300).
    pub timeout: Duration,
    /// ID of the Paperless custom field that gets a link to the archive copy
    /// (`PAPERLESS_RAW_SCAN_FIELD`). `None`: no link.
    pub raw_scan_field: Option<u32>,
}

static STATICS: OnceLock<Statics> = OnceLock::new();
static ENDPOINT: OnceLock<iroh::Endpoint> = OnceLock::new();

/// The worker's iroh endpoint (its machine key), for talking to clients.
pub async fn init_endpoint(
    key: &scanmanager_core::identity::NodeKey,
    port: Option<u16>,
) -> eyre::Result<()> {
    let endpoint = scanmanager_core::net::endpoint(key, vec![], port).await?;
    ENDPOINT
        .set(endpoint)
        .map_err(|_| eyre::eyre!("statics::init_endpoint called twice"))
}

pub fn endpoint() -> &'static iroh::Endpoint {
    ENDPOINT
        .get()
        .expect("statics::init_endpoint must run before any workflow step")
}

fn statics() -> &'static Statics {
    STATICS
        .get()
        .expect("statics::init must run before any workflow step")
}

/// Builds storage and the Paperless settings from `config`. Fails early (at
/// startup, not in the middle of a job) when something is missing or wrong.
/// `manager` is the manager client, when there is a manager.
pub fn init(config: &Config, manager: Option<scanmanager_core::Client>) -> eyre::Result<()> {
    let storage = |prefix: &str| -> eyre::Result<Storage> {
        config.require(&format!("{prefix}_URI"))?;
        Ok(Storage::from_vars(prefix, config.vars())
            .wrap_err_with(|| format!("setting up {prefix}"))?
            .layer(RetryLayer::new()))
    };

    let paperless = match config.get("PAPERLESS_URL").map(str::trim).filter(|u| !u.is_empty()) {
        None => None,
        Some(url) => Some(Paperless {
            url: url.trim_end_matches('/').to_string(),
            api_key: config.get("PAPERLESS_API_KEY").map(str::to_string),
            timeout: Duration::from_secs(match config.get("PAPERLESS_TIMEOUT_SECS") {
                None => 300,
                Some(s) => s.parse().wrap_err("PAPERLESS_TIMEOUT_SECS must be a whole number")?,
            }),
            raw_scan_field: match config.get("PAPERLESS_RAW_SCAN_FIELD").map(str::trim) {
                None | Some("") => None,
                Some(s) => Some(
                    s.parse()
                        .wrap_err("PAPERLESS_RAW_SCAN_FIELD must be a custom field ID (a number)")?,
                ),
            },
        }),
    };

    let statics = Statics {
        app_storage: storage("APP_STORAGE")?,
        archive_storage: storage("ARCHIVE_STORAGE")?,
        paperless,
        manager,
    };
    STATICS
        .set(statics)
        .map_err(|_| eyre::eyre!("statics::init called twice"))
}

/// Shared working storage for files moving between pipeline steps. Must be
/// reachable by every worker (S3-compatible storage in production), since each step can run
/// on a different worker.
pub static APP_STORAGE: LazyLock<Storage> = LazyLock::new(|| statics().app_storage.clone());

/// Long-term storage for archival copies (lossless TIFF / AVIF).
pub static ARCHIVE_STORAGE: LazyLock<Storage> =
    LazyLock::new(|| statics().archive_storage.clone());

pub fn paperless() -> Option<&'static Paperless> {
    statics().paperless.as_ref()
}

/// The manager, or `None` when settings come from the environment.
pub fn manager() -> Option<&'static scanmanager_core::Client> {
    statics().manager.as_ref()
}
