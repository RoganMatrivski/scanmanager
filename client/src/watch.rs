//! Watching the scan folder.
//!
//! `notify` reports that something changed; a file is only handed on once its
//! size and modification time have stayed the same for the settle time,
//! because scanners write files gradually. Only files directly in the folder
//! count (not `done/`, `failed/` or other subfolders). A settled file is then
//! only queued if its image header reads (`App::on_ready`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use notify::{PollWatcher, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;

/// Extensions the pipeline can decode (`prepare` loads images).
pub const EXTENSIONS: &[&str] = &["jpg", "jpeg", "png", "tif", "tiff", "webp", "bmp"];

pub struct Options {
    pub dir: PathBuf,
    /// Use notify's polling watcher (for mounts that don't emit events).
    pub poll: bool,
    pub settle: Duration,
}

/// Extensions of files still being written (scanners, SMB/FTP uploads and
/// browsers save to one of these and rename when done).
const IN_PROGRESS: &[&str] = &["tmp", "part", "partial", "crdownload", "download", "filepart"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A scan to pick up.
    Scan,
    /// Not ours or not finished: hidden, temporary, in a subfolder.
    Skip,
    /// A finished file the pipeline can't read (worth a warning).
    Unsupported,
}

/// What `path` is to this client (by name only).
pub fn classify(dir: &Path, path: &Path) -> Kind {
    if path.parent() != Some(dir) {
        return Kind::Skip;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return Kind::Skip;
    };
    if name.starts_with('.') || name.starts_with('~') {
        return Kind::Skip;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return Kind::Skip;
    };
    let ext = ext.to_ascii_lowercase();
    if IN_PROGRESS.contains(&ext.as_str()) {
        Kind::Skip
    } else if EXTENSIONS.contains(&ext.as_str()) {
        Kind::Scan
    } else {
        Kind::Unsupported
    }
}

#[cfg(test)]
fn is_scan(dir: &Path, path: &Path) -> bool {
    classify(dir, path) == Kind::Scan
}

/// Classifies `path`, warning about an unsupported file only the first time.
fn check(dir: &Path, path: &Path, warned: &mut std::collections::HashSet<PathBuf>) -> bool {
    match classify(dir, path) {
        Kind::Scan => true,
        Kind::Skip => false,
        Kind::Unsupported => {
            if warned.insert(path.to_path_buf()) {
                tracing::warn!(file = %path.display(), "Ignoring file: not an image type the pipeline can read");
            }
            false
        }
    }
}

/// Size and mtime, or `None` if it's not a readable regular file (yet).
pub(crate) fn fingerprint(path: &Path) -> Option<(u64, SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    Some((meta.len(), meta.modified().ok()?))
}

/// Tracks candidate files until they stop changing.
#[derive(Default)]
pub struct Settler {
    seen: HashMap<PathBuf, ((u64, SystemTime), Instant)>,
}

impl Settler {
    /// Something happened to `path`.
    pub fn touch(&mut self, path: PathBuf, now: Instant) {
        match fingerprint(&path) {
            Some(fp) => match self.seen.get(&path) {
                Some((old, _)) if *old == fp => {}
                _ => {
                    self.seen.insert(path, (fp, now));
                }
            },
            None => {
                self.seen.remove(&path);
            }
        }
    }

    /// Files unchanged for at least `settle`; they stop being tracked.
    pub fn ready(&mut self, now: Instant, settle: Duration) -> Vec<PathBuf> {
        let mut ready = Vec::new();
        self.seen.retain(|path, (fp, since)| match fingerprint(path) {
            None => false,
            Some(current) if current != *fp => {
                *fp = current;
                *since = now;
                true
            }
            Some(_) if now.duration_since(*since) >= settle => {
                ready.push(path.clone());
                false
            }
            Some(_) => true,
        });
        ready.sort();
        ready
    }
}

/// Starts watching. Every file already in the folder, and every new or
/// changed one, comes out of the returned channel once it has settled. The
/// returned guard must be kept alive.
pub fn spawn(opts: Options) -> eyre::Result<(Box<dyn Watcher + Send>, mpsc::Receiver<PathBuf>)> {
    let (event_tx, mut event_rx) = mpsc::unbounded_channel::<PathBuf>();
    let handler = move |res: notify::Result<notify::Event>| match res {
        Ok(event) => {
            for path in event.paths {
                let _ = event_tx.send(path);
            }
        }
        Err(e) => tracing::warn!("Watch error: {e}"),
    };

    let mut watcher: Box<dyn Watcher + Send> = if opts.poll {
        let config = notify::Config::default().with_poll_interval(Duration::from_secs(2));
        Box::new(PollWatcher::new(handler, config)?)
    } else {
        Box::new(RecommendedWatcher::new(handler, notify::Config::default())?)
    };
    watcher.watch(&opts.dir, RecursiveMode::NonRecursive)?;

    let (ready_tx, ready_rx) = mpsc::channel(64);
    let dir = opts.dir.clone();
    let settle = opts.settle;
    tokio::spawn(async move {
        let mut settler = Settler::default();
        let mut warned = std::collections::HashSet::new();
        // files that arrived while the client was down
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if check(&dir, &entry.path(), &mut warned) {
                    settler.touch(entry.path(), Instant::now());
                }
            }
        }
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        loop {
            tokio::select! {
                Some(path) = event_rx.recv() => {
                    if check(&dir, &path, &mut warned) {
                        settler.touch(path, Instant::now());
                    }
                }
                _ = tick.tick() => {
                    for path in settler.ready(Instant::now(), settle) {
                        if ready_tx.send(path).await.is_err() {
                            return;
                        }
                    }
                }
            }
        }
    });

    Ok((watcher, ready_rx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_only_top_level_images() {
        let dir = Path::new("/scans");
        assert!(is_scan(dir, Path::new("/scans/page.JPG")));
        assert!(is_scan(dir, Path::new("/scans/page.tiff")));
        assert!(!is_scan(dir, Path::new("/scans/done/page.jpg")));
        assert!(!is_scan(dir, Path::new("/scans/.page.jpg")));
        assert!(!is_scan(dir, Path::new("/scans/~page.jpg")));
        assert!(!is_scan(dir, Path::new("/scans/page.jpg.part")));
        assert_eq!(classify(dir, Path::new("/scans/page.jpg.PARTIAL")), Kind::Skip);
        assert_eq!(classify(dir, Path::new("/scans/notes.txt")), Kind::Unsupported);
        assert!(!is_scan(dir, Path::new("/scans/page.tmp")));
        assert!(!is_scan(dir, Path::new("/scans/notes.txt")));
        assert!(!is_scan(dir, Path::new("/scans/noext")));
    }

    #[test]
    fn waits_until_the_file_stops_changing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        std::fs::write(&path, b"12").unwrap();

        let settle = Duration::from_secs(3);
        let t0 = Instant::now();
        let mut s = Settler::default();
        s.touch(path.clone(), t0);
        assert!(s.ready(t0 + Duration::from_secs(1), settle).is_empty());

        // still being written: the clock restarts
        std::fs::write(&path, b"1234").unwrap();
        assert!(s.ready(t0 + Duration::from_secs(2), settle).is_empty());
        assert!(s.ready(t0 + Duration::from_secs(4), settle).is_empty());
        assert_eq!(s.ready(t0 + Duration::from_secs(5), settle), vec![path.clone()]);
        // handed on once
        assert!(s.ready(t0 + Duration::from_secs(9), settle).is_empty());
    }

    #[test]
    fn forgets_deleted_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.jpg");
        std::fs::write(&path, b"12").unwrap();
        let t0 = Instant::now();
        let mut s = Settler::default();
        s.touch(path.clone(), t0);
        std::fs::remove_file(&path).unwrap();
        assert!(s.ready(t0 + Duration::from_secs(10), Duration::from_secs(1)).is_empty());
    }

    #[tokio::test]
    async fn notices_new_files_in_both_modes() {
        for poll in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let existing = dir.path().join("before.png");
            std::fs::write(&existing, b"x").unwrap();
            std::fs::create_dir(dir.path().join("done")).unwrap();

            let (_guard, mut rx) = spawn(Options {
                dir: dir.path().to_path_buf(),
                poll,
                settle: Duration::from_millis(300),
            })
            .unwrap();

            let first = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
            assert_eq!(first.as_deref(), Some(existing.as_path()), "poll={poll}");

            let new = dir.path().join("after.jpg");
            std::fs::write(&new, b"y").unwrap();
            std::fs::write(dir.path().join("done/ignored.jpg"), b"z").unwrap();
            let second = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
            assert_eq!(second.as_deref(), Some(new.as_path()), "poll={poll}");
        }
    }
}
