//! Talking to the manager: request authentication and fetching settings.
//!
//! Every call made through the generated [`Client`](crate::Client) goes
//! through [`sign_request`], which adds the credentials from the client's
//! [`Auth`]. Build one with [`client`].

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use eyre::{Context, eyre};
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
        let resolved = client(manager_url, auth)?
            .get_config()
            .send()
            .await
            .map_err(describe)
            .wrap_err_with(|| format!("fetching settings from {manager_url}"))?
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
}

/// Turns progenitor errors into something readable (the manager answers
/// errors with `{"error": "..."}`).
fn describe(e: progenitor::progenitor_client::Error<crate::types::Error>) -> eyre::Report {
    use progenitor::progenitor_client::Error as E;
    match e {
        E::ErrorResponse(r) => eyre!("manager answered {}: {}", r.status(), r.error),
        E::UnexpectedResponse(r) => eyre!("manager answered {}", r.status()),
        other => eyre!(other.to_string()),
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

        let config = Config::fetch(&url, &key).await.unwrap();
        assert_eq!(config.node_id, id);
        assert_eq!(config.role, "worker");
        assert_eq!(config.get("rust-test"), Some("hello"));

        admin.delete_node().id(id.as_str()).send().await.unwrap();
    }
}
