//! Talking to the manager: request authentication and fetching settings.
//!
//! Every call made through the generated [`Client`](crate::Client) goes
//! through [`sign_request`], which adds the credentials from the client's
//! [`Auth`]. Build one with [`client`].

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eyre::eyre;
use reqwest::header::{AUTHORIZATION, HeaderValue};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::identity::NodeKey;

const TIMEOUT: Duration = Duration::from_secs(20);

/// How requests to the manager are authenticated.
#[derive(Debug, Clone)]
pub enum Auth {
    /// No credentials (only useful for public endpoints like `/openapi.json`).
    None,
    /// Signed with the machine's key. The normal way for workers and clients.
    Signed(NodeKey),
    /// Per-machine token from `POST /nodes/{id}/token` (fallback).
    NodeToken(String),
    /// The manager's `ADMIN_TOKEN`, for admin tools and tests.
    Admin(String),
}

/// A manager client that authenticates every request with `auth`.
pub fn client(manager_url: &str, auth: Auth) -> eyre::Result<crate::Client> {
    let http = reqwest::Client::builder()
        .timeout(TIMEOUT)
        .connect_timeout(Duration::from_secs(10))
        .build()?;
    Ok(crate::Client::new_with_client(
        manager_url.trim_end_matches('/'),
        http,
        auth,
    ))
}

/// The bytes a machine signs; must match `signingString` in
/// `manager/src/auth.ts`.
pub fn signing_string(method: &str, path_and_query: &str, timestamp: u64, body: &[u8]) -> String {
    format!(
        "scanmanager-v1\n{}\n{}\n{}\n{}",
        method.to_ascii_uppercase(),
        path_and_query,
        timestamp,
        hex::encode(Sha256::digest(body)),
    )
}

/// Progenitor pre-request hook (see `generate_api!` in `lib.rs`).
pub async fn sign_request(auth: &Auth, req: &mut reqwest::Request) -> eyre::Result<()> {
    let bearer = |token: &str| {
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| eyre!("token is not a valid header value"))
    };
    match auth {
        Auth::None => {}
        Auth::Admin(token) | Auth::NodeToken(token) => {
            req.headers_mut().insert(AUTHORIZATION, bearer(token)?);
        }
        Auth::Signed(key) => {
            let body = match req.body() {
                None => &[][..],
                Some(b) => b
                    .as_bytes()
                    .ok_or_else(|| eyre!("can't sign a streaming request body"))?,
            };
            let url = req.url();
            let path = match url.query() {
                Some(q) if !q.is_empty() => format!("{}?{q}", url.path()),
                _ => url.path().to_string(),
            };
            let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
            let message = signing_string(req.method().as_str(), &path, timestamp, body);
            let signature = hex::encode(key.sign(message.as_bytes()));

            let headers = req.headers_mut();
            headers.insert("X-Node-Id", HeaderValue::from_str(&key.id().to_string())?);
            headers.insert("X-Timestamp", HeaderValue::from(timestamp));
            headers.insert("X-Signature", HeaderValue::from_str(&signature)?);
        }
    }
    Ok(())
}

/// Settings for this machine, as returned by `GET /config`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// Machine ID as the manager knows it.
    pub node_id: String,
    /// `worker` or `client`.
    pub role: String,
    pub name: Option<String>,
    /// Merged settings (`global`, then role, then machine).
    pub values: BTreeMap<String, String>,
    /// Settings that point at an unset Cloudflare secret.
    pub missing: Vec<String>,
}

impl Config {
    /// Downloads this machine's settings, signing the request with `key`.
    pub async fn fetch(manager_url: &str, key: &NodeKey) -> eyre::Result<Self> {
        Self::fetch_with(manager_url, Auth::Signed(key.clone())).await
    }

    /// Same as [`fetch`](Self::fetch) with any kind of machine credentials.
    pub async fn fetch_with(manager_url: &str, auth: Auth) -> eyre::Result<Self> {
        Self::try_fetch(manager_url, auth).await.map_err(|e| e.report)
    }

    /// Fetches the settings and saves them to `cache`. If the manager can't
    /// be reached (network error, timeout, 5xx), falls back to the settings
    /// saved by the last successful fetch, so a machine keeps working while
    /// the manager is down.
    ///
    /// When the manager answers but refuses (e.g. 401 because the machine
    /// was removed), the cache is *not* used: that's a decision, not an
    /// outage.
    ///
    /// The cache holds passwords; keep it somewhere only this machine's user
    /// can read (on Unix it is created with mode 0600).
    pub async fn load(manager_url: &str, auth: Auth, cache: &Path) -> eyre::Result<Self> {
        match Self::try_fetch(manager_url, auth).await {
            Ok(config) => {
                if let Err(e) = config.save_cache(manager_url, cache) {
                    tracing::warn!(path = %cache.display(), "Couldn't save settings cache: {e:#}");
                }
                Ok(config)
            }
            Err(FetchError { report, outage: true }) => match Self::read_cache(manager_url, cache) {
                Ok(Some((config, fetched_at))) => {
                    tracing::warn!(
                        path = %cache.display(),
                        age_secs = now_secs().saturating_sub(fetched_at),
                        "Manager unreachable, using the last saved settings: {report:#}"
                    );
                    Ok(config)
                }
                Ok(None) => Err(report.wrap_err("manager unreachable and no saved settings")),
                Err(e) => Err(report.wrap_err(format!(
                    "manager unreachable and the saved settings are unusable: {e:#}"
                ))),
            },
            Err(FetchError { report, .. }) => Err(report),
        }
    }

    async fn try_fetch(manager_url: &str, auth: Auth) -> Result<Self, FetchError> {
        let resolved = client(manager_url, auth)
            .map_err(|report| FetchError { report, outage: false })?
            .get_config()
            .send()
            .await
            .map_err(|e| {
                let mut e = FetchError::from(e);
                e.report = e.report.wrap_err(format!("fetching settings from {manager_url}"));
                e
            })?
            .into_inner();

        Ok(Self {
            node_id: resolved.node.id,
            role: resolved.node.role.to_string(),
            name: resolved.node.name,
            values: resolved.config.into_iter().collect(),
            missing: resolved.missing,
        })
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Like [`get`](Self::get) but an error naming the key when it's not set.
    pub fn require(&self, key: &str) -> eyre::Result<&str> {
        self.get(key).ok_or_else(|| {
            if self.missing.iter().any(|m| m == key) {
                eyre!("setting {key} points at a Cloudflare secret that is not set on the manager")
            } else {
                eyre!("setting {key} is not set (on the manager, or in the environment without MANAGER_URL)")
            }
        })
    }

    /// All settings as `(key, value)` pairs.
    pub fn vars(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.values.iter().map(|(k, v)| (k.clone(), v.clone()))
    }

    fn save_cache(&self, manager_url: &str, path: &Path) -> eyre::Result<()> {
        let cached = Cached {
            manager_url: manager_url.to_string(),
            fetched_at: now_secs(),
            config: self.clone(),
        };
        let json = serde_json::to_vec_pretty(&cached)?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // write then rename, so a crash never leaves half a file
        let tmp = path.with_extension("tmp");
        {
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            let mut file = options.open(&tmp)?;
            std::io::Write::write_all(&mut file, &json)?;
            file.sync_all()?;
        }
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// The cached settings and when they were fetched, if there are any for
    /// this manager.
    fn read_cache(manager_url: &str, path: &Path) -> eyre::Result<Option<(Self, u64)>> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let cached: Cached = serde_json::from_slice(&bytes)?;
        if cached.manager_url != manager_url {
            tracing::warn!(
                cached = %cached.manager_url,
                "Saved settings are from a different manager, ignoring them"
            );
            return Ok(None);
        }
        Ok(Some((cached.config, cached.fetched_at)))
    }
}

/// What's saved on disk after a successful fetch.
#[derive(Serialize, Deserialize)]
struct Cached {
    manager_url: String,
    fetched_at: u64,
    config: Config,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

struct FetchError {
    report: eyre::Report,
    /// The manager couldn't be reached or failed (network, timeout, 5xx), as
    /// opposed to answering with a refusal (4xx).
    outage: bool,
}

/// A permanent public link (`<manager>/f/<token>`) to `key` in the workers'
/// archive storage, served as `name`. Workers only. The manager keeps one
/// link per key, so asking again returns the same URL.
pub async fn create_link(client: &crate::Client, key: &str, name: &str) -> eyre::Result<String> {
    let link = client
        .create_link()
        .body(crate::types::CreateLinkBody::builder().key(key).name(name))
        .send()
        .await
        .map_err(|e| FetchError::from(e).report.wrap_err(format!("creating a link to {key}")))?
        .into_inner();
    Ok(link.url)
}

/// Turns progenitor errors into something readable (the manager answers
/// errors with `{"error": "..."}`).
impl From<progenitor::progenitor_client::Error<crate::types::Error>> for FetchError {
    fn from(e: progenitor::progenitor_client::Error<crate::types::Error>) -> Self {
        use progenitor::progenitor_client::Error as E;
        let status = e.status();
        let report = match e {
            E::ErrorResponse(r) => eyre!("manager answered {}: {}", r.status(), r.error),
            E::UnexpectedResponse(r) => eyre!("manager answered {}", r.status()),
            other => eyre!(other.to_string()),
        };
        // no HTTP status: couldn't connect, timed out, or a garbled response
        let outage = status.is_none_or(|s| s.is_server_error());
        Self { report, outage }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signing_string_format() {
        assert_eq!(
            signing_string("get", "/config", 1700000000, b""),
            "scanmanager-v1\nGET\n/config\n1700000000\n\
             e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    fn sample() -> Config {
        Config {
            node_id: "abc".into(),
            role: "worker".into(),
            name: None,
            values: [("REDIS_URL".to_string(), "redis://x".to_string())].into(),
            missing: vec![],
        }
    }

    #[test]
    fn cache_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/config.json");
        sample().save_cache("http://m", &path).unwrap();
        let (config, _) = Config::read_cache("http://m", &path).unwrap().unwrap();
        assert_eq!(config, sample());
        // other manager: ignored
        assert!(Config::read_cache("http://other", &path).unwrap().is_none());
    }

    #[tokio::test]
    async fn load_falls_back_to_cache_when_manager_is_down() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        // nothing listens on port 9 (discard) here
        let url = "http://127.0.0.1:9";
        let key = NodeKey::generate().unwrap();

        let err = Config::load(url, Auth::Signed(key.clone()), &path).await.unwrap_err();
        assert!(format!("{err:#}").contains("no saved settings"), "{err:#}");

        sample().save_cache(url, &path).unwrap();
        let config = Config::load(url, Auth::Signed(key), &path).await.unwrap();
        assert_eq!(config, sample());
    }

    /// End-to-end against a running manager:
    ///
    /// ```sh
    /// cd manager && npx wrangler dev        # in another terminal
    /// MANAGER_URL=http://127.0.0.1:8787 ADMIN_TOKEN=... \
    ///   cargo test -p scanmanager-core -- --ignored
    /// ```
    #[tokio::test]
    #[ignore = "needs a running manager (MANAGER_URL, ADMIN_TOKEN)"]
    async fn fetch_from_running_manager() {
        let url = std::env::var("MANAGER_URL").expect("MANAGER_URL");
        let admin = client(&url, Auth::Admin(std::env::var("ADMIN_TOKEN").expect("ADMIN_TOKEN"))).unwrap();
        let key = NodeKey::generate().unwrap();
        let id = key.id().to_string();

        // unregistered: refused
        let err = Config::fetch(&url, &key).await.unwrap_err();
        assert!(format!("{err:#}").contains("401"), "{err:#}");

        admin
            .put_node()
            .id(id.as_str())
            .body(crate::types::PutNodeBody::builder().role(crate::types::PutNodeBodyRole::Worker))
            .send()
            .await
            .unwrap();
        admin
            .put_config()
            .scope(id.as_str())
            .key("rust-test")
            .body(crate::types::PutConfig { value: Some("hello".into()), secret: None })
            .send()
            .await
            .unwrap();

        // a worker gets one link per archive key
        let me = client(&url, Auth::Signed(key.clone())).unwrap();
        let link = create_link(&me, "rust-test/a.avif", "a.avif").await.unwrap();
        assert!(link.starts_with(&format!("{}/f/", url.trim_end_matches('/'))), "{link}");
        assert_eq!(create_link(&me, "rust-test/a.avif", "a.avif").await.unwrap(), link);
        let token = link.rsplit('/').next().unwrap();
        admin.delete_link().token(token).send().await.unwrap();

        let config = Config::fetch(&url, &key).await.unwrap();
        assert_eq!(config.node_id, id);
        assert_eq!(config.role, "worker");
        assert_eq!(config.get("rust-test"), Some("hello"));

        // load() saves the settings...
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("config.json");
        Config::load(&url, Auth::Signed(key.clone()), &cache).await.unwrap();
        assert!(cache.exists());

        // ...but a removed machine is refused even though a cache exists
        admin.delete_node().id(id.as_str()).send().await.unwrap();
        let err = Config::load(&url, Auth::Signed(key), &cache).await.unwrap_err();
        assert!(format!("{err:#}").contains("401"), "{err:#}");
    }
}
