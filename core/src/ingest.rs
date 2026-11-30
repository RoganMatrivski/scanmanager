//! Job tickets and the client ↔ worker protocol.
//!
//! A client puts an [`IngestJob`] on the queue for every new scan. The
//! ticket only describes the file; the bytes stay on the client until a worker
//! downloads them over iroh (iroh-blobs, by hash) and, once the file is safely
//! stored, sends a release message ([`RELEASE_ALPN`]) so the client can let it go.

use apalis_core::task::builder::TaskBuilder;
use apalis_redis::RedisStorage;
use redis::AsyncCommands;
use futures::SinkExt;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

/// First job of every workflow: one scanned file waiting on a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestJob {
    /// Machine ID of the client that has the file (hex iroh public key).
    pub client: String,
    /// BLAKE3 hash of the file (hex), its iroh-blobs address.
    pub hash: String,
    /// Original file name; archive and OCR outputs keep its stem.
    pub name: String,
    pub size: u64,
}

/// The workflow queue, typed by its start job.
pub type Queue = RedisStorage<IngestJob>;

/// Connects to the shared queue with the settings every component must use.
pub async fn connect(redis_url: &str) -> eyre::Result<Queue> {
    let conn = apalis_redis::connect(redis_url).await?;
    Ok(RedisStorage::new(conn).with_config(crate::redis_config()))
}

/// Starts a workflow for `job` under a task ID chosen by the caller, so the
/// caller can follow the task with [`task_state`].
///
/// Same encoding as apalis-workflow's `WorkflowSink::push_start` (the job's
/// JSON with no workflow metadata, which the worker reads as step 0); that
/// one only picks a random ID and doesn't return it.
pub async fn enqueue(queue: &mut Queue, job: &IngestJob, task_id: Ulid) -> eyre::Result<()> {
    let task = TaskBuilder::new(serde_json::to_vec(job)?)
        .task_id(task_id.into())
        .build();
    queue.send(task).await?;
    Ok(())
}

/// Where a task stands, as far as it matters to a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// Waiting, running or between retries.
    Active,
    /// Finished.
    Done,
    /// Gave up (out of retries) or killed.
    Dead,
    /// No record of it (never enqueued, or cleaned up).
    Unknown,
}

/// Looks the task up in apalis-redis' own keys: `<queue>:dead` (set of dead
/// task IDs) and `<queue>:meta:<id>` (hash with a `status` field). Needs only
/// read access to those two keys (see docs/redis.md).
pub async fn task_state(queue: &mut Queue, task_id: Ulid) -> eyre::Result<TaskState> {
    let mut conn = queue.get_connection().clone();
    let config = queue.get_config();
    let id = task_id.to_string();

    let dead: bool = conn.sismember(config.dead_jobs_set(), &id).await?;
    if dead {
        return Ok(TaskState::Dead);
    }
    let status: Option<String> = conn
        .hget(format!("{}:{id}", config.job_meta_hash()), "status")
        .await?;
    Ok(match status.as_deref() {
        None => TaskState::Unknown,
        Some("Done") => TaskState::Done,
        Some("Killed") => TaskState::Dead,
        Some(_) => TaskState::Active,
    })
}

/// ALPN of the release protocol. The worker opens a bi-stream, sends the
/// 32-byte hash and finishes; the client answers [`RELEASE_OK`] once it has
/// let the file go. Repeating it is harmless.
pub const RELEASE_ALPN: &[u8] = b"scanmanager/release/1";
pub const RELEASE_OK: u8 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_json_is_stable() {
        // Clients and workers of different builds share the queue: keep the
        // wire format explicit.
        let job = IngestJob {
            client: "ab".into(),
            hash: "cd".into(),
            name: "scan.jpg".into(),
            size: 3,
        };
        assert_eq!(
            serde_json::to_string(&job).unwrap(),
            r#"{"client":"ab","hash":"cd","name":"scan.jpg","size":3}"#
        );
    }
}
