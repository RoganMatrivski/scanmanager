//! What the client does with files: queue them, follow their jobs, and let
//! them go when a worker releases them (or when giving up on them).

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use eyre::WrapErr;
use iroh_blobs::Hash;
use scanmanager_core::ingest::{self, IngestJob, Queue};
use tokio::sync::Mutex;
use ulid::Ulid;

use crate::jobs::{Action, Entry, GiveUpReason, Jobs, Policy, decide};
use crate::store::Store;

pub struct App {
    /// This machine's ID; workers download from it.
    pub id: String,
    pub watch_dir: PathBuf,
    pub done_dir: PathBuf,
    pub failed_dir: PathBuf,
    pub store: Store,
    pub jobs: Mutex<Jobs>,
    pub queue: Mutex<Queue>,
    pub policy: Policy,
    pub unreadable: Mutex<Unreadable>,
}

/// How long a file may sit unchanged with an unreadable header before it's
/// moved to the failed folder.
const UNREADABLE_GIVE_UP: Duration = Duration::from_secs(10 * 60);

/// Settled files whose image header didn't read, with their size + mtime and
/// since when they've looked like that. In memory only: a restart starts over.
#[derive(Default)]
pub struct Unreadable(HashMap<PathBuf, ((u64, SystemTime), Instant)>);

impl Unreadable {
    /// The header check on `path` just failed.
    fn note(&mut self, path: &Path, now: Instant) {
        let Some(fp) = crate::watch::fingerprint(path) else {
            self.0.remove(path);
            return;
        };
        match self.0.get(path) {
            Some((old, _)) if *old == fp => {}
            _ => {
                self.0.insert(path.to_path_buf(), (fp, now));
            }
        }
    }

    /// Files unchanged and unreadable for at least `after`; they stop being
    /// tracked. Gone or changed files are dropped too (a change goes back
    /// through the watcher and gets checked again).
    fn expired(&mut self, now: Instant, after: Duration) -> Vec<PathBuf> {
        let mut out = Vec::new();
        self.0.retain(|path, (fp, since)| {
            if crate::watch::fingerprint(path) != Some(*fp) {
                false
            } else if now.duration_since(*since) >= after {
                out.push(path.clone());
                false
            } else {
                true
            }
        });
        out.sort();
        out
    }
}

impl fmt::Debug for App {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("App").field("id", &self.id).finish_non_exhaustive()
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

impl App {
    /// A scan has settled in the watch folder.
    pub async fn on_ready(&self, path: &Path) -> eyre::Result<()> {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return Ok(());
        };
        if self.store.pending_hash(name).await?.is_some() {
            // already waiting (e.g. seen again after a restart)
            return Ok(());
        }
        let owned = path.to_path_buf();
        if let Err(e) = tokio::task::spawn_blocking(move || readable_header(&owned)).await? {
            // the next write to it brings it back here; if none comes, give_up_unreadable moves it
            tracing::warn!(%name, "Not a readable image yet (still being written?), leaving it: {e:#}");
            self.unreadable.lock().await.note(path, Instant::now());
            return Ok(());
        }
        self.unreadable.lock().await.0.remove(path);
        let size = std::fs::metadata(path)?.len();
        let hash = self.store.add(path, name).await?;

        let mut jobs = self.jobs.lock().await;
        let key = hash.to_hex();
        if jobs.entries.contains_key(&key) {
            tracing::info!(%name, %hash, "Same content as a file already waiting, not queueing it twice");
            return Ok(());
        }
        jobs.entries.insert(
            key,
            Entry {
                name: name.to_string(),
                size,
                task_id: None,
                rounds: 0,
                next_check: 0,
            },
        );
        jobs.save()?;
        tracing::info!(%name, %hash, size, "New scan");
        drop(jobs);
        self.check_due().await
    }

    /// Queues, checks or gives up on every waiting file whose time has come.
    pub async fn check_due(&self) -> eyre::Result<()> {
        let mut jobs = self.jobs.lock().await;
        let now = now();
        let due: Vec<String> = jobs
            .entries
            .iter()
            .filter(|(_, e)| e.next_check <= now)
            .map(|(k, _)| k.clone())
            .collect();

        for key in due {
            let entry = jobs.entries[&key].clone();
            let state = match entry.task_id {
                None => None,
                Some(id) => {
                    let (state, latest) =
                        ingest::task_state(&mut *self.queue.lock().await, id).await?;
                    // remember the newest step's task, so the next check starts there
                    jobs.entries.get_mut(&key).expect("present").task_id = Some(latest);
                    Some(state)
                }
            };
            let action = decide(&entry, state, now, &self.policy);
            tracing::debug!(name = %entry.name, ?state, ?action, "Checked job");
            match action {
                Action::Enqueue => {
                    let task_id = Ulid::generate();
                    let job = IngestJob {
                        client: self.id.clone(),
                        hash: key.clone(),
                        name: entry.name.clone(),
                        size: entry.size,
                    };
                    ingest::enqueue(&mut *self.queue.lock().await, &job, task_id).await?;
                    let e = jobs.entries.get_mut(&key).expect("present");
                    e.task_id = Some(task_id);
                    e.rounds += 1;
                    e.next_check = now + self.policy.check_every.as_secs();
                    tracing::info!(name = %entry.name, %task_id, round = e.rounds, "Queued");
                }
                Action::CheckAt(at) => {
                    jobs.entries.get_mut(&key).expect("present").next_check = at;
                }
                Action::RetryAt(at) => {
                    tracing::warn!(
                        name = %entry.name,
                        round = entry.rounds,
                        retry_in_secs = at - now,
                        "Job died (no worker could get the file?), will queue it again"
                    );
                    let e = jobs.entries.get_mut(&key).expect("present");
                    e.task_id = None;
                    e.next_check = at;
                }
                Action::GiveUp(reason) => {
                    match reason {
                        GiveUpReason::Fatal => tracing::error!(
                            name = %entry.name,
                            "The worker can't process this file (see the worker log), moving it to the failed folder"
                        ),
                        GiveUpReason::TooManyRounds => tracing::error!(
                            name = %entry.name,
                            rounds = entry.rounds,
                            "Giving up after too many failed jobs, moving it to the failed folder"
                        ),
                    }
                    let hash: Hash = key.parse()?;
                    self.let_go(&mut jobs, hash, &self.failed_dir).await?;
                }
            }
        }
        jobs.save()
    }

    /// Moves files that stayed unreadable and unchanged too long to the failed folder.
    pub async fn give_up_unreadable(&self) -> eyre::Result<()> {
        let expired = self.unreadable.lock().await.expired(Instant::now(), UNREADABLE_GIVE_UP);
        for path in expired {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let to = move_file(&path, &self.failed_dir, name)
                .wrap_err_with(|| format!("moving {} to {}", path.display(), self.failed_dir.display()))?;
            tracing::error!(
                %name,
                to = %to.display(),
                "Still not a readable image after {} minutes, moved it to the failed folder",
                UNREADABLE_GIVE_UP.as_secs() / 60
            );
        }
        Ok(())
    }

    /// A worker has safely stored the file with this hash.
    pub async fn release(&self, hash: Hash) -> eyre::Result<()> {
        let mut jobs = self.jobs.lock().await;
        let moved = self.let_go(&mut jobs, hash, &self.done_dir).await?;
        jobs.save()?;
        if moved.is_empty() {
            tracing::debug!(%hash, "Release for a file that isn't waiting (already released?)");
        } else {
            tracing::info!(files = ?moved, "Released, moved to the done folder");
        }
        Ok(())
    }

    /// Moves the hash's files from the watch folder to `dest`, then untags it
    /// (GC then drops the stored copy) and stops following it.
    ///
    /// Moves come first: if one fails (e.g. the folder isn't writable), the
    /// tags stay, the caller gets the error, and a repeated release tries
    /// again. Untagging first would answer the repeat with "nothing pending"
    /// and leave the original in the watch folder, untracked.
    async fn let_go(&self, jobs: &mut Jobs, hash: Hash, dest: &Path) -> eyre::Result<Vec<String>> {
        let names = move_then_untag(&self.store, &self.watch_dir, hash, dest).await?;
        jobs.entries.remove(&hash.to_hex());
        Ok(names)
    }

    /// After a restart: follow every tagged file, forget entries whose tags
    /// are gone.
    pub async fn reconcile(&self) -> eyre::Result<()> {
        let pending = self.store.pending().await?;
        let mut jobs = self.jobs.lock().await;
        for (name, hash) in &pending {
            jobs.entries.entry(hash.to_hex()).or_insert_with(|| Entry {
                name: name.clone(),
                size: std::fs::metadata(self.watch_dir.join(name)).map(|m| m.len()).unwrap_or(0),
                task_id: None,
                rounds: 0,
                next_check: 0,
            });
        }
        jobs.entries
            .retain(|key, _| pending.iter().any(|(_, h)| &h.to_hex() == key));
        jobs.save()?;
        tracing::info!(waiting = jobs.entries.len(), "Picked up where it left off");
        Ok(())
    }
}

/// Checks the content (not the extension) starts like an image the worker can
/// read. Catches zero-filled or half-written starts, not files cut off at the end.
fn readable_header(path: &Path) -> eyre::Result<()> {
    image::ImageReader::open(path)?.with_guessed_format()?.into_dimensions()?;
    Ok(())
}

/// See [`App::let_go`].
async fn move_then_untag(
    store: &Store,
    watch_dir: &Path,
    hash: Hash,
    dest: &Path,
) -> eyre::Result<Vec<String>> {
    let names: Vec<String> = store
        .pending()
        .await?
        .into_iter()
        .filter(|(_, h)| *h == hash)
        .map(|(name, _)| name)
        .collect();
    for name in &names {
        let from = watch_dir.join(name);
        if from.exists() {
            move_file(&from, dest, name)
                .wrap_err_with(|| format!("moving {} to {}", from.display(), dest.display()))?;
        }
    }
    store.untag(hash).await?;
    Ok(names)
}

/// Moves `from` into `dir`, adding `-1`, `-2`, ... to the name if taken.
fn move_file(from: &Path, dir: &Path, name: &str) -> eyre::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    let ext = path.extension().and_then(|e| e.to_str());
    let mut to = dir.join(name);
    let mut n = 1;
    while to.exists() {
        to = dir.join(match ext {
            Some(ext) => format!("{stem}-{n}.{ext}"),
            None => format!("{stem}-{n}"),
        });
        n += 1;
    }
    std::fs::rename(from, &to)?;
    Ok(to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_header_rejects_unfinished_files() {
        let dir = tempfile::tempdir().unwrap();
        let sparse = dir.path().join("scan.tif");
        std::fs::write(&sparse, vec![0u8; 4096]).unwrap();
        assert!(readable_header(&sparse).is_err());
        let text = dir.path().join("scan.jpg");
        std::fs::write(&text, b"not an image").unwrap();
        assert!(readable_header(&text).is_err());

        let png = dir.path().join("ok.png");
        image::RgbImage::new(2, 2).save(&png).unwrap();
        assert!(readable_header(&png).is_ok());
    }

    #[test]
    fn unreadable_expires_only_when_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let (stuck, growing, gone) =
            (dir.path().join("a.tif"), dir.path().join("b.tif"), dir.path().join("c.tif"));
        for p in [&stuck, &growing, &gone] {
            std::fs::write(p, [0u8; 8]).unwrap();
        }
        let t0 = Instant::now();
        let after = Duration::from_secs(600);
        let mut u = Unreadable::default();
        for p in [&stuck, &growing, &gone] {
            u.note(p, t0);
        }
        // noting the same unchanged file again keeps its original time
        u.note(&stuck, t0 + Duration::from_secs(300));
        assert!(u.expired(t0 + Duration::from_secs(599), after).is_empty());

        std::fs::write(&growing, [0u8; 16]).unwrap();
        std::fs::remove_file(&gone).unwrap();
        assert_eq!(u.expired(t0 + after, after), vec![stuck.clone()]);
        assert!(u.0.is_empty(), "changed and deleted files are dropped");
    }

    #[test]
    fn move_file_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let done = dir.path().join("done");
        for content in ["one", "two"] {
            let from = dir.path().join("a.jpg");
            std::fs::write(&from, content).unwrap();
            move_file(&from, &done, "a.jpg").unwrap();
        }
        assert_eq!(std::fs::read_to_string(done.join("a.jpg")).unwrap(), "one");
        assert_eq!(std::fs::read_to_string(done.join("a-1.jpg")).unwrap(), "two");
    }

    #[tokio::test]
    async fn failed_move_keeps_the_file_pending() {
        let dir = tempfile::tempdir().unwrap();
        let watch = dir.path().join("scans");
        std::fs::create_dir(&watch).unwrap();
        let scan = watch.join("a.jpg");
        std::fs::write(&scan, b"scan").unwrap();
        let store = Store::open(&dir.path().join("blobs")).await.unwrap();
        let hash = store.add(&scan, "a.jpg").await.unwrap();

        // a file where the done folder should be: the move can't succeed
        let blocked = watch.join("done");
        std::fs::write(&blocked, b"").unwrap();
        let err = move_then_untag(&store, &watch, hash, &blocked).await.unwrap_err();
        assert!(format!("{err:#}").contains("moving"), "{err:#}");
        assert!(scan.exists());
        assert_eq!(store.pending().await.unwrap(), vec![("a.jpg".to_string(), hash)]);

        // once the folder is usable, a repeated release goes through
        std::fs::remove_file(&blocked).unwrap();
        let moved = move_then_untag(&store, &watch, hash, &blocked).await.unwrap();
        assert_eq!(moved, vec!["a.jpg".to_string()]);
        assert!(!scan.exists() && blocked.join("a.jpg").exists());
        assert!(store.pending().await.unwrap().is_empty());
    }
}
