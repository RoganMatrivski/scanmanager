use apalis::prelude::BoxDynError;
use scanmanager_imgproc as imgproc;
use std::time::Duration;
use tracing::info;

use crate::workflows::FileData;

pub async fn paperless(file: FileData) -> Result<FileData, BoxDynError> {
    let images = file
        .inspect(|img: &imgproc::Images| Ok(img.clone()))
        .await?;
    let file_key = file.file_key.clone();

    let filename = format!("{}.{}", file_key, images.ocr_ext);

    let paperless_url = std::env::var("PAPERLESS_URL")
        .map(|s| s.trim_end_matches('/').to_string())
        .unwrap_or_default();
    let paperless_api_key = std::env::var("PAPERLESS_API_KEY").ok();

    if paperless_url.is_empty() {
        return Err("PAPERLESS_URL is not set".into());
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| BoxDynError::from(e))?;

    let part = reqwest::multipart::Part::bytes(images.ocr.clone()).file_name(filename.clone());

    let form = reqwest::multipart::Form::new().part("document", part);

    let mut headers = reqwest::header::HeaderMap::new();
    if let Some(api_key) = paperless_api_key {
        let auth_val = format!("Token {}", api_key);
        if let Ok(val) = reqwest::header::HeaderValue::from_str(&auth_val) {
            headers.insert(reqwest::header::AUTHORIZATION, val);
        }
    }

    info!(file_key = %file_key, filename = %filename, "Starting paperless upload job");

    let response = client
        .post(format!("{}/api/documents/post_document/", paperless_url))
        .headers(headers.clone())
        .multipart(form)
        .send()
        .await
        .map_err(|e| BoxDynError::from(e))?;

    if !response.status().is_success() {
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        return Err(BoxDynError::from(format!(
            "Paperless upload failed: {} - {}",
            status, text
        )));
    }

    let task_id = response
        .json::<String>()
        .await
        .map_err(|e| BoxDynError::from(e))?;
    info!(file_key = %file_key, task_id = %task_id, "Paperless document posted successfully, waiting for processing");

    let start_time = std::time::Instant::now();
    let timeout = Duration::from_secs(300);

    loop {
        if start_time.elapsed() > timeout {
            return Err(BoxDynError::from("Paperless document processing timed out"));
        }

        tokio::time::sleep(Duration::from_secs(2)).await;

        let task_resp = match client
            .get(format!("{}/api/tasks/{}/", paperless_url, task_id))
            .headers(headers.clone())
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => continue,
        };

        if !task_resp.status().is_success() {
            continue;
        }

        #[derive(serde::Deserialize)]
        struct TaskStatus {
            status: String,
            result: Option<String>,
        }

        if let Ok(ts) = task_resp.json::<TaskStatus>().await {
            info!(file_key = %file_key, task_id = %task_id, status = %ts.status, "Polling paperless task status");
            match ts.status.as_str() {
                "SUCCESS" => {
                    info!(file_key = %file_key, task_id = %task_id, "Paperless document processed successfully");
                    break;
                }
                "FAILURE" => {
                    return Err(BoxDynError::from(format!(
                        "Paperless document processing failed: {:?}",
                        ts.result
                    )));
                }
                _ => {}
            }
        }
    }

    Ok(file)
}
