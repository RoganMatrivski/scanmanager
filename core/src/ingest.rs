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

/// Where a workflow stands, as far as it matters to a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskState {
    /// A step is waiting, running or between retries.
    Active,
    /// The last step finished.
    Done,
    /// A step ran out of retries (e.g. the client was offline). Worth
    /// queueing again later.
    Dead,
    /// A step failed in a way retrying can't fix (the worker raised an
    /// `AbortError`, e.g. the image can't be decoded). Don't queue it again.
    Killed,
    /// No record of the first task (never enqueued, or cleaned up).
    Unknown,
}

/// Follows a workflow from `task_id` and returns its state plus the ID of
/// the newest task in it (store that and pass it next time).
///
/// apalis-workflow runs every step as its own task: when a step finishes,
/// its task is `Done` and its `result` names the task of the next step
/// (`{"Ok":{"Next":{"next_task_id":...}}}`). Reads only apalis-redis' own
/// keys, `<queue>:dead` and `<queue>:meta:<id>` (see docs/redis.md).
pub async fn task_state(queue: &mut Queue, task_id: Ulid) -> eyre::Result<(TaskState, Ulid)> {
    let mut conn = queue.get_connection().clone();
    let config = queue.get_config().clone();
    let mut id = task_id;

    // a workflow has a handful of steps; the bound only guards against loops
    for _ in 0..64 {
        let key = id.to_string();
        let meta = format!("{}:{key}", config.job_meta_hash());
        let status: Option<String> = conn.hget(&meta, "status").await?;
        // Killed tasks are in the dead set too, so look at the status first.
        if status.as_deref() == Some("Killed") {
            return Ok((TaskState::Killed, id));
        }
        let dead: bool = conn.sismember(config.dead_jobs_set(), &key).await?;
        if dead {
            return Ok((TaskState::Dead, id));
        }
        let state = match status.as_deref() {
            // a next step that isn't written yet still counts as running
            None if id != task_id => TaskState::Active,
            None => TaskState::Unknown,
            Some("Done") => {
                let result: Option<String> = conn.hget(&meta, "result").await?;
                match result.as_deref().and_then(next_task_id) {
                    Some(next) => {
                        id = next;
                        continue;
                    }
                    None => TaskState::Done,
                }
            }
            Some(_) => TaskState::Active,
        };
        return Ok((state, id));
    }
    eyre::bail!("workflow from task {task_id} has too many steps")
}

/// The next step's task ID from a finished task's `result`, if there is one.
fn next_task_id(result: &str) -> Option<Ulid> {
    let value: serde_json::Value = serde_json::from_str(result).ok()?;
    value["Ok"]["Next"]["next_task_id"].as_str()?.parse().ok()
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
    fn reads_the_next_step_from_a_result() {
        let next = Ulid::generate();
        let result = format!(r#"{{"Ok":{{"Next":{{"next_task_id":"{next}","result":{{"name":"a"}}}}}}}}"#);
        assert_eq!(next_task_id(&result), Some(next));
        assert_eq!(next_task_id(r#"{"Ok":{"Complete":{}}}"#), None);
        assert_eq!(next_task_id("not json"), None);
    }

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
