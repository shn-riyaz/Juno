//! Watches the tracked folders and asks for an incremental re-index when they change (juno/watcher.py).
//!
//! Python registers every subfolder with Qt's QFileSystemWatcher (up to 6,000 of them) and re-registers new ones as
//! they appear. Here each tracked folder is one recursive watch (ReadDirectoryChangesW on Windows, through the notify
//! crate), so there is no folder limit and new subfolders are covered at once. Changes are debounced: the callback
//! runs once the folders have been quiet for the debounce time, so a large copy finishes before indexing starts.
//!
//! Changes indexing would never see do not wake it: inside dot-folders and the other folders discovery skips
//! (node_modules, __pycache__, AppData...), to dot-files, Office's "~$" lock files and credential-looking files, and
//! inside the data folder (when it lies in a tracked folder, indexing would otherwise wake itself), and a folder's own
//! times (which change when indexing reads a file in it). Python's watcher
//! reacts to all of these (each one starts a run that finds nothing to do).

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};

use crate::paths::{looks_secret, normcase, realpath, skip_dir};

pub const DEBOUNCE: Duration = Duration::from_millis(2000);
pub const MAX_WAIT: Duration = Duration::from_secs(20);

enum Signal {
    Change,
    Stop,
}

pub struct FolderWatcher {
    roots: Vec<PathBuf>,
    ignore: Vec<PathBuf>,
    watcher: Option<RecommendedWatcher>,
    signals: mpsc::Sender<Signal>,
}

/// Whether a change at ``path`` matters to indexing: under one of ``roots``, outside skipped folders and ``ignore``,
/// and not a file discovery leaves out.
pub fn matters(path: &Path, roots: &[PathBuf], ignore: &[PathBuf]) -> bool {
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let p_norm = normcase(&path.to_string_lossy());
    let matches_prefix = |base: &Path| -> Option<usize> {
        let b_norm = normcase(&base.to_string_lossy());
        let b = b_norm.trim_end_matches(sep);
        if b.is_empty() {
            p_norm.starts_with(sep).then_some(0)
        } else if p_norm == b {
            Some(b.len())
        } else if p_norm.starts_with(b) && p_norm.as_bytes().get(b.len()) == Some(&(sep as u8)) {
            Some(b.len())
        } else {
            None
        }
    };
    if ignore.iter().any(|folder| matches_prefix(folder).is_some()) {
        return false;
    }
    let Some(prefix_len) = roots.iter().find_map(|root| matches_prefix(root)) else { return false };
    let rest = p_norm[prefix_len..].trim_start_matches(sep);
    if rest.is_empty() {
        return true; // the tracked folder itself
    }
    let parts: Vec<&str> = rest.split(sep).filter(|p| !p.is_empty()).collect();
    let Some((name, folders)) = parts.split_last() else { return true };
    if folders.iter().any(|f| skip_dir(f)) {
        return false;
    }
    // the last part may be a folder or a file (a removed one cannot be asked which): skip what either rule skips
    !(name.starts_with('.') || name.starts_with("~$") || looks_secret(name) || skip_dir(name))
}

impl FolderWatcher {
    /// ``changed`` runs on the watcher's own thread once the folders have been quiet for ``debounce`` (or at most
    /// `MAX_WAIT` after the first pending change so continuous writes never starve indexing).
    /// ``ignore``: folders whose changes never count (the data folder).
    pub fn new(debounce: Duration, ignore: &[PathBuf], changed: impl Fn() + Send + 'static) -> FolderWatcher {
        let (signals, inbox) = mpsc::channel::<Signal>();
        std::thread::Builder::new()
            .name("folder watcher".into())
            .spawn(move || {
                let mut due: Option<Instant> = None;
                let mut first_pending: Option<Instant> = None;
                loop {
                    let signal = match due {
                        None => inbox.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected),
                        Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
                    };
                    match signal {
                        Ok(Signal::Change) => {
                            let now = Instant::now();
                            let first = *first_pending.get_or_insert(now);
                            due = Some((now + debounce).min(first + MAX_WAIT));
                        }
                        Ok(Signal::Stop) => {
                            due = None;
                            first_pending = None;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            due = None;
                            first_pending = None;
                            changed();
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .expect("the folder watcher's thread");
        FolderWatcher { roots: vec![], ignore: ignore.iter().map(|p| realpath(p)).collect(), watcher: None, signals }
    }

    /// Whether folders are being watched.
    pub fn active(&self) -> bool {
        self.watcher.is_some() && !self.roots.is_empty()
    }

    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Watch these folders and everything under them (replacing what was watched before). Folders that are missing
    /// are left out; a folder that cannot be watched is reported, and the others are still watched.
    pub fn set_roots(&mut self, roots: &[PathBuf]) -> Vec<String> {
        self.watcher = None;
        let candidates: Vec<PathBuf> = roots.iter().filter(|r| r.is_dir()).map(|r| realpath(r)).collect();
        if candidates.is_empty() {
            self.roots.clear();
            let _ = self.signals.send(Signal::Stop);
            return vec![];
        }
        let (watched, ignore, signals) = (candidates.clone(), self.ignore.clone(), self.signals.clone());
        let handler = move |event: notify::Result<notify::Event>| {
            let relevant = match &event {
                // an overflow or a lost watch: changes may have been missed, so look
                Err(_) => true,
                Ok(event) if matches!(event.kind, EventKind::Access(_)) => false,
                // a folder's own times change when a file in it is read (indexing would wake itself),
                // but never drop directory rename events (ModifyKind::Name(_))
                Ok(event)
                    if matches!(event.kind, EventKind::Modify(k) if !matches!(k, notify::event::ModifyKind::Name(_)))
                        && !event.paths.is_empty()
                        && event.paths.iter().all(|p| p.is_dir()) =>
                {
                    false
                }
                Ok(event) => event.paths.is_empty() || event.paths.iter().any(|p| matters(p, &watched, &ignore)),
            };
            if relevant {
                let _ = signals.send(Signal::Change);
            }
        };
        let mut problems = vec![];
        let mut active_roots = vec![];
        match notify::recommended_watcher(handler) {
            Ok(mut watcher) => {
                for root in candidates {
                    if let Err(error) = watcher.watch(&root, RecursiveMode::Recursive) {
                        problems.push(format!("{} is not watched: {error}", root.display()));
                    } else {
                        active_roots.push(root);
                    }
                }
                if active_roots.is_empty() {
                    self.watcher = None;
                    let _ = self.signals.send(Signal::Stop);
                } else {
                    self.watcher = Some(watcher);
                }
            }
            Err(error) => {
                problems.push(format!("Folders are not watched: {error}"));
                let _ = self.signals.send(Signal::Stop);
            }
        }
        self.roots = active_roots;
        problems
    }

    pub fn stop(&mut self) {
        self.set_roots(&[]);
        let _ = self.signals.send(Signal::Stop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn what_matters() {
        let roots = [PathBuf::from(native(r"C:\docs"))];
        let ignore = [PathBuf::from(native(r"C:\docs\juno-data"))];
        assert!(matters(Path::new(native(r"C:\docs\report.docx")), &roots, &ignore));
        assert!(matters(Path::new(native(r"C:\docs\a\b\notes.md")), &roots, &ignore));
        assert!(matters(Path::new(native(r"C:\docs\new folder")), &roots, &ignore));
        assert!(!matters(Path::new(native(r"C:\docs\.git\index")), &roots, &ignore));
        assert!(!matters(Path::new(native(r"C:\docs\app\node_modules\x\y.js")), &roots, &ignore));
        assert!(!matters(Path::new(native(r"C:\docs\~$report.docx")), &roots, &ignore));
        assert!(!matters(Path::new(native(r"C:\docs\.env")), &roots, &ignore));
        assert!(!matters(Path::new(native(r"C:\docs\juno-data\index.sqlite-wal")), &roots, &ignore));
        assert!(!matters(Path::new(native(r"C:\elsewhere\file.txt")), &roots, &ignore));
    }

    /// Real changes on disk: one call per burst, after the folder is quiet; ignored changes give none.
    #[test]
    fn debounced_changes() {
        let folder = std::env::temp_dir().join(format!("juno-watch-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let mut watcher = FolderWatcher::new(Duration::from_millis(300), &[], move || {
            counter.fetch_add(1, Ordering::SeqCst);
        });
        assert!(watcher.set_roots(&[folder.clone()]).is_empty());
        assert!(watcher.active());
        let settle = || std::thread::sleep(Duration::from_millis(900));
        settle();
        calls.store(0, Ordering::SeqCst); // macOS may still report the folders made just before the watch began
        for i in 0..5 {
            std::fs::write(folder.join("sub").join(format!("note{i}.txt")), "hello").unwrap();
            std::thread::sleep(Duration::from_millis(50));
        }
        settle();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "one call for a burst of five files");
        std::fs::create_dir_all(folder.join(".hidden")).unwrap();
        std::fs::write(folder.join(".hidden").join("x.txt"), "x").unwrap();
        std::fs::write(folder.join("~$lock.docx"), "x").unwrap();
        settle();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "dot-folders and lock files do not count");
        std::fs::create_dir_all(folder.join("new").join("deeper")).unwrap();
        settle();
        std::fs::write(folder.join("new").join("deeper").join("late.md"), "x").unwrap();
        settle();
        assert_eq!(calls.load(Ordering::SeqCst), 3, "new subfolders are watched at once");
        watcher.stop();
        std::fs::write(folder.join("after.txt"), "x").unwrap();
        settle();
        assert_eq!(calls.load(Ordering::SeqCst), 3, "nothing after stop");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
