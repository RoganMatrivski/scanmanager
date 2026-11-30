use apalis::prelude::BoxDynError;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::Value;
use std::time::{Duration, Instant};
use tracing::{info, warn};

use crate::statics::APP_STORAGE;
use crate::workflows::FileData;

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const POLL_TIMEOUT: Duration = Duration::from_secs(300);

/// Key of the marker that records the Paperless task for this file, so a
/// retried step polls the existing task instead of uploading a duplicate
/// (Paperless accepts duplicates by default).
pub fn marker_key(file: &FileData) -> String {
    format!("{}.paperless", file.file_key)
}

/// Uploads the working file to Paperless (filename = original name) and waits
/// for consumption. Skipped with a warning when `PAPERLESS_URL` is unset.
pub async fn paperless(file: FileData) -> Result<FileData, BoxDynError> {
    let base_url = std::env::var("PAPERLESS_URL")
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_default();
    if base_url.is_empty() {
        warn!(name = %file.name, "PAPERLESS_URL is not set, skipping Paperless upload");
        return Ok(file);
    }

    let mut headers = HeaderMap::new();
    if let Ok(api_key) = std::env::var("PAPERLESS_API_KEY") {
        headers.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Token {api_key}"))?);
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .default_headers(headers)
        .build()?;

    let marker = marker_key(&file);
    let task_id = if APP_STORAGE.exists(&marker).await? {
        let id = String::from_utf8(APP_STORAGE.read(&marker).await?)?;
        info!(name = %file.name, task_id = %id, "Already uploaded, resuming poll");
        id
    } else {
        let id = upload(&client, &base_url, &file).await?;
        APP_STORAGE.create(&marker, id.clone(), None).await?;
        info!(name = %file.name, task_id = %id, "Uploaded to Paperless, waiting for processing");
        id
    };

    wait_for_task(&client, &base_url, &task_id).await?;
    info!(name = %file.name, %task_id, "Paperless document processed");
    Ok(file)
}

async fn upload(client: &reqwest::Client, base_url: &str, file: &FileData) -> eyre::Result<String> {
    let part = reqwest::multipart::Part::bytes(file.read().await?).file_name(file.name.clone());
    let form = reqwest::multipart::Form::new().part("document", part);

    let response = client
        .post(format!("{base_url}/api/documents/post_document/"))
        .multipart(form)
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        eyre::bail!("Paperless upload failed: {status} - {text}");
    }
    Ok(response.json::<String>().await?)
}

/// Polls `/api/tasks/?task_id=` until the task completes. Handles both the
/// paginated (API v10+, `{"results": [...]}`) and plain-list (older) shapes, and
/// both upper- and lower-case status values.
async fn wait_for_task(client: &reqwest::Client, base_url: &str, task_id: &str) -> eyre::Result<()> {
    let start = Instant::now();
    loop {
        if start.elapsed() > POLL_TIMEOUT {
            eyre::bail!("Paperless task {task_id} timed out");
        }
        tokio::time::sleep(POLL_INTERVAL).await;

        let resp = match client
            .get(format!("{base_url}/api/tasks/"))
            .query(&[("task_id", task_id)])
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                warn!(%task_id, status = %r.status(), "Task poll failed");
                continue;
            }
            Err(e) => {
                warn!(%task_id, error = %e, "Task poll failed");
                continue;
            }
        };

        let body: Value = resp.json().await?;
        let task = body
            .get("results")
            .unwrap_or(&body)
            .as_array()
            .and_then(|tasks| tasks.first());
        let Some(task) = task else { continue };

        let status = task["status"].as_str().unwrap_or_default().to_ascii_lowercase();
        tracing::debug!(%task_id, %status, "Polled Paperless task");
        match status.as_str() {
            "success" => return Ok(()),
            "failure" | "revoked" => {
                let result = task.get("result_data").or_else(|| task.get("result"));
                eyre::bail!("Paperless task {task_id} {status}: {result:?}");
            }
            _ => {}
        }
    }
}
