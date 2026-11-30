use std::time::Duration;

pub mod identity;
pub mod ingest;
pub mod machine;
pub mod net;
pub mod manager;

pub use manager::Config;

// Client for the manager API. Every request goes through
// `manager::sign_request`, which adds the credentials in `manager::Auth`.
progenitor::generate_api!(
    spec = "../manager/openapi.json",
    interface = Builder,
    inner_type = crate::manager::Auth,
    pre_hook_async = crate::manager::sign_request,
);

/// Name of the apalis queue shared by every client and worker.
///
/// apalis-redis would otherwise name the queue after the job type's full Rust
/// path (`std::any::type_name::<T>()`), so moving or duplicating the type would
/// silently send jobs to a different queue.
pub const QUEUE: &str = "scanmanager";

/// Redis backend config every component must use to talk to the shared queue.
///
/// - Batch size 1: jobs are heavy, so each worker takes one at a time instead
///   of the default 10, which let the first worker to poll grab the whole
///   backlog while the others sat idle.
/// - Heartbeats are tightened from the defaults (30s x 10 missed = 5 min) so a
///   crashed worker's in-flight task is re-enqueued after roughly 30 seconds.
pub fn redis_config() -> apalis_redis::Config {
    apalis_redis::Config::default()
        .queue(QUEUE)
        .batch_size(1)
        .heartbeat_interval(Duration::from_secs(10))
        .missed_heartbeats(3)
}
