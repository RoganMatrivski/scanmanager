use apalis::prelude::BoxDynError;
use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde_json::Value;
use std::time::{Duration, Instant};
use tracing::{info, warn};

use crate::statics::APP_STORAGE;
use crate::workflows::{FileData, fatal};

const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Key of the marker that records the Paperless task for this file, so a
/// retried step polls the existing task instead of uploading a duplicate
/// (Paperless accepts duplicates by default).
pub fn marker_key(file: &FileData) -> String {
    format!("{}.paperless", file.file_key)
}

/// Uploads the working file to Paperless (filename = original name) and waits
/// for consumption. Skipped with a warning when `PAPERLESS_URL` is unset.
pub async fn paperless(file: FileData) -> Result<FileData, BoxDynError> {
    if file.already_done {
        return Ok(file);
    }
    let Some(settings) = crate::statics::paperless() else {
        warn!(name = %file.name, "PAPERLESS_URL is not set, skipping Paperless upload");
        return Ok(file);
    };
    let base_url = settings.url.as_str();

    let mut headers = HeaderMap::new();
    if let Some(api_key) = &settings.api_key {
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
        let id = upload(&client, base_url, &file).await?;
        APP_STORAGE.create(&marker, id.clone(), None).await?;
        info!(name = %file.name, task_id = %id, "Uploaded to Paperless, waiting for processing");
        id
    };

    wait_for_task(&client, base_url, &task_id, settings.timeout).await?;
    info!(name = %file.name, %task_id, "Paperless document processed");
    Ok(file)
}

async fn upload(
    client: &reqwest::Client,
    base_url: &str,
    file: &FileData,
) -> Result<String, BoxDynError> {
    post_document(client, base_url, &file.name, file.read().await?).await
}

/// Uploads `bytes` as `name`; returns the Paperless task ID.
async fn post_document(
    client: &reqwest::Client,
    base_url: &str,
    name: &str,
    bytes: Vec<u8>,
) -> Result<String, BoxDynError> {
    let part = reqwest::multipart::Part::bytes(bytes).file_name(name.to_string());
    let form = reqwest::multipart::Form::new().part("document", part);

    let response = client
        .post(format!("{base_url}/api/documents/post_document/"))
        .multipart(form)
        .send()
        .await?;

    let status = response.status();
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        let error = eyre::eyre!("Paperless upload failed: {status} - {text}");
        // Paperless rejected the document itself. Auth, rate limits and
        // server errors can go away, so those are retried.
        let retryable = status.is_server_error()
            || matches!(status.as_u16(), 401 | 403 | 404 | 408 | 429);
        return Err(if retryable { error.into() } else { fatal(error) });
    }
    Ok(response.json::<String>().await?)
}

/// Polls `/api/tasks/?task_id=` until the task completes. Handles both the
/// paginated (API v10+, `{"results": [...]}`) and plain-list (older) shapes, and
/// both upper- and lower-case status values.
async fn wait_for_task(
    client: &reqwest::Client,
    base_url: &str,
    task_id: &str,
    timeout: Duration,
) -> Result<(), BoxDynError> {
    let start = Instant::now();
    loop {
        if start.elapsed() > timeout {
            return Err(eyre::eyre!("Paperless task {task_id} timed out").into());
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
                // Paperless tried and couldn't consume the document.
                // 3.x puts the reason in result_data.error_message (next to a
                // long traceback); older versions use a plain `result` string.
                let reason = task["result_data"]["error_message"]
                    .as_str()
                    .or_else(|| task["result"].as_str())
                    .unwrap_or("no reason given");
                return Err(fatal(eyre::eyre!("Paperless task {task_id} {status}: {reason}")));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apalis::prelude::AbortError;

    /// Against a real Paperless (docker/compose.test.yml):
    ///
    /// ```sh
    /// PAPERLESS_URL=http://127.0.0.1:58000 PAPERLESS_API_KEY=<token>     ///   cargo test -p scanmanager-worker paperless -- --ignored
    /// ```
    #[tokio::test]
    #[ignore = "needs a running Paperless (PAPERLESS_URL, PAPERLESS_API_KEY)"]
    async fn paperless_rejecting_a_document_is_fatal() {
        let url = std::env::var("PAPERLESS_URL").expect("PAPERLESS_URL");
        let key = std::env::var("PAPERLESS_API_KEY").expect("PAPERLESS_API_KEY");
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, HeaderValue::from_str(&format!("Token {key}")).unwrap());
        let client = reqwest::Client::builder().default_headers(headers).build().unwrap();

        // a WebP header with nothing after it: accepted, then fails to consume
        let broken = b"RIFF\x24\x00\x00\x00WEBPVP8 \x18\x00\x00\x00".to_vec();
        let task = post_document(&client, &url, "broken.webp", broken).await.unwrap();
        let err = wait_for_task(&client, &url, &task, Duration::from_secs(120))
            .await
            .unwrap_err();
        assert!(err.downcast_ref::<AbortError>().is_some(), "not fatal: {err}");
        assert!(err.to_string().contains("failure"), "{err}");

        // a wrong token is worth retrying, not fatal
        let bad = reqwest::Client::builder()
            .default_headers(HeaderMap::from_iter([(
                AUTHORIZATION,
                HeaderValue::from_static("Token wrong"),
            )]))
            .build()
            .unwrap();
        let err = post_document(&bad, &url, "x.webp", vec![1, 2, 3]).await.unwrap_err();
        assert!(err.downcast_ref::<AbortError>().is_none(), "401 must not be fatal: {err}");
    }
}
