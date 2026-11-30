//! Following the job of each waiting file.
//!
//! apalis-redis gives up on a job after 25 quick retries (~5 minutes), so a
//! worker that couldn't reach this client (e.g. it was offline) leaves a dead
//! job behind. The client checks the job of every waiting file now and then
//! and queues a new one when the old one died, waiting longer each round.
//! After `max_rounds` dead jobs the file is given up on (moved to `failed/`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use scanmanager_core::ingest::TaskState;
use serde::{Deserialize, Serialize};
use ulid::Ulid;

#[derive(Debug, Clone, Copy)]
pub struct Policy {
    /// How often a running job is checked.
    pub check_every: Duration,
    /// Wait before re-queueing after the first dead job; doubles each round.
    pub retry_base: Duration,
    pub retry_max: Duration,
    /// Dead jobs before the file is given up on.
    pub max_rounds: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            check_every: Duration::from_secs(60),
            retry_base: Duration::from_secs(5 * 60),
            retry_max: Duration::from_secs(6 * 3600),
            max_rounds: 5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    /// The job currently queued for this file, if any.
    pub task_id: Option<Ulid>,
    /// Jobs queued so far.
    pub rounds: u32,
    /// Unix seconds when to look at it next.
    pub next_check: u64,
}

/// What to do with a waiting file whose check is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Queue a (new) job now.
    Enqueue,
    /// Look again at this time.
    CheckAt(u64),
    /// The job is dead: forget it and queue a new one at this time.
    RetryAt(u64),
    /// Too many dead jobs.
    GiveUp,
}

/// `state` is the queued job's state (`None` when no job is queued).
pub fn decide(entry: &Entry, state: Option<TaskState>, now: u64, policy: &Policy) -> Action {
    match state {
        None => Action::Enqueue,
        Some(TaskState::Active) => Action::CheckAt(now + policy.check_every.as_secs()),
        // Done but still waiting: the release message got lost. A new job
        // skips straight to release (the worker remembers finished hashes).
        Some(TaskState::Done) => Action::Enqueue,
        Some(TaskState::Dead | TaskState::Unknown) => {
            if entry.rounds >= policy.max_rounds {
                Action::GiveUp
            } else {
                let factor = 2u64.saturating_pow(entry.rounds.saturating_sub(1));
                let wait = (policy.retry_base.as_secs().saturating_mul(factor))
                    .min(policy.retry_max.as_secs());
                Action::RetryAt(now + wait)
            }
        }
    }
}

/// Waiting files by hash (hex), saved in the state directory.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Jobs {
    pub entries: BTreeMap<String, Entry>,
    #[serde(skip)]
    path: PathBuf,
}

impl Jobs {
    pub fn load(path: &Path) -> eyre::Result<Self> {
        let mut jobs: Jobs = match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Jobs::default(),
            Err(e) => return Err(e.into()),
        };
        jobs.path = path.to_path_buf();
        Ok(jobs)
    }

    /// Write then rename, so a crash never leaves half a file.
    pub fn save(&self) -> eyre::Result<()> {
        let tmp = self.path.with_extension("tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(rounds: u32) -> Entry {
        Entry {
            name: "a.jpg".into(),
            size: 1,
            task_id: Some(Ulid::generate()),
            rounds,
            next_check: 0,
        }
    }

    #[test]
    fn decisions() {
        let p = Policy::default();
        assert_eq!(decide(&entry(0), None, 100, &p), Action::Enqueue);
        assert_eq!(decide(&entry(1), Some(TaskState::Active), 100, &p), Action::CheckAt(160));
        assert_eq!(decide(&entry(1), Some(TaskState::Done), 100, &p), Action::Enqueue);
        // dead: wait 5 min, then 10, 20, ...
        assert_eq!(decide(&entry(1), Some(TaskState::Dead), 0, &p), Action::RetryAt(300));
        assert_eq!(decide(&entry(2), Some(TaskState::Dead), 0, &p), Action::RetryAt(600));
        assert_eq!(decide(&entry(3), Some(TaskState::Unknown), 0, &p), Action::RetryAt(1200));
        assert_eq!(decide(&entry(5), Some(TaskState::Dead), 0, &p), Action::GiveUp);
    }

    #[test]
    fn wait_is_capped() {
        let p = Policy { max_rounds: 100, ..Policy::default() };
        assert_eq!(decide(&entry(40), Some(TaskState::Dead), 0, &p), Action::RetryAt(6 * 3600));
    }

    #[test]
    fn save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("jobs.json");
        let mut jobs = Jobs::load(&path).unwrap();
        jobs.entries.insert("ab".into(), entry(2));
        jobs.save().unwrap();
        let again = Jobs::load(&path).unwrap();
        assert_eq!(again.entries, jobs.entries);
    }
}
