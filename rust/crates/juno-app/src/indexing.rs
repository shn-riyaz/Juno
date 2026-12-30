//! Indexing in the app (JunoWindow.start_index, watch_folders and auto_index in juno/ui.py, startup.run_tasks):
//! a quiet catch-up after the panel starts (after startup::TASK_DELAY when started at sign-in), and a run whenever
//! the folder watcher sees the tracked folders settle after a change.
//!
//! Runs are automatic ones (Python's background runs): a quarter of the CPUs, and on battery only names and text,
//! with another try each minute until mains power is back. One run at a time: a change during a run brings
//! another run right after it. The footer and Settings → Folders say what the run is doing, a notification says what it
//! indexed, and each run's summary goes to logs\juno-app.log.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use juno_core::embed::Embedder;
use juno_core::indexer::on_battery;
use juno_core::runtime::Runtime;
use juno_core::{Progress, Settings, Summary};

const BATTERY_RETRY: Duration = Duration::from_secs(60);

/// What the app hears from a run.
pub enum Report {
    Working(Working),
    Done(Outcome),
}

/// What a run is doing now.
pub struct Working {
    /// "Reading files"
    pub label: &'static str,
    /// "120 of 300" in this step; empty while that is not known
    pub count: String,
    /// How far the whole run is, 0–1, never going back; None while it still looks for changes.
    pub fraction: Option<f32>,
}

/// How a run ended.
pub struct Outcome {
    /// Settings' line while nothing runs: "Up to date · checked at 14:05"
    pub state: String,
    /// The notification's title and text, when files were indexed and Settings allows it.
    pub notice: Option<(String, String)>,
}

pub type Reporter = Box<dyn Fn(Report) + Send + Sync>;

pub struct Indexing {
    /// the data folder: settings are read again at each run (Settings can change them while Juno runs)
    home: std::path::PathBuf,
    runtime: Arc<Runtime>,
    busy: AtomicBool,
    pending: AtomicBool,
    cancel: AtomicBool,
    retrying: AtomicBool,
    report: Reporter,
}

fn phase_label(phase: &'static str) -> &'static str {
    match phase {
        "scanning" => "Looking for changes",
        "names" => "Adding new files",
        "indexing" => "Reading files",
        "embedding" => "Learning meaning",
        "reading code" => "Reading code",
        "learning code" => "Learning code",
        "reading pictures" => "Reading pictures",
        "embedding pictures" => "Learning pictures",
        other => other,
    }
}

/// The part of the bar each step fills. A run takes the steps in this order and leaves out those with nothing to do,
/// so the bar may jump ahead but never starts over.
fn span(phase: &str) -> Option<(f32, f32)> {
    Some(match phase {
        "indexing" => (0.0, 0.35),
        "embedding" => (0.35, 0.65),
        "reading pictures" => (0.65, 0.85),
        "embedding pictures" => (0.85, 0.92),
        "reading code" => (0.92, 0.94),
        "learning code" => (0.94, 1.0),
        _ => return None, // looking for changes: how much there is to do is not known yet
    })
}

/// How far a run is once ``p`` is reported, when it was at ``reached`` before.
fn fraction(p: &Progress, reached: Option<f32>) -> Option<f32> {
    let Some((from, to)) = span(p.phase) else { return reached };
    let share = if p.total == 0 { 1.0 } else { (p.done as f32 / p.total as f32).min(1.0) };
    Some((from + (to - from) * share).max(reached.unwrap_or(0.0)))
}

fn file_name(path: &str) -> String {
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    if name.chars().count() <= 60 { name } else { name.chars().take(59).collect::<String>() + "…" }
}

/// The notification after a run: None when it indexed nothing.
fn notice(summary: &Summary) -> Option<(String, String)> {
    let count = summary.indexed;
    let names: Vec<String> = summary.indexed_paths.iter().map(|p| file_name(p)).collect();
    let (first, rest) = names.split_first()?;
    let files = match (count, rest) {
        (1, _) => first.clone(),
        (2, [second, ..]) => format!("{first} and {second}"),
        (3, [second, third, ..]) => format!("{first}, {second} and {third}"),
        (_, [second, ..]) => format!("{first}, {second} and {} more", count - 2),
        _ => format!("{first} and {} more", count - 1),
    };
    let ready = if count == 1 { "is" } else { "are" };
    let text = if summary.paused.is_some() {
        format!("{files} {ready} ready to search by name and text. The rest waits for mains power.")
    } else {
        format!("{files} {ready} ready to search.")
    };
    Some((format!("Indexed {count} file{}", if count == 1 { "" } else { "s" }), text))
}

/// ``notify``: settings' index_notifications.
fn outcome(result: &Result<Summary, String>, notify: bool) -> Outcome {
    let notice = |summary| if notify { notice(summary) } else { None };
    match result {
        Ok(summary) if summary.paused.is_some() => {
            Outcome { state: "On battery: names and text are searchable, the rest waits for mains power".into(), notice: notice(summary) }
        }
        Ok(summary) => Outcome { state: format!("Up to date · checked at {}", chrono::Local::now().format("%H:%M")), notice: notice(summary) },
        Err(error) => Outcome { state: format!("Indexing failed: {error}"), notice: None },
    }
}

impl Indexing {
    pub fn new(settings: Settings, runtime: Arc<Runtime>, report: Reporter) -> Arc<Indexing> {
        Arc::new(Indexing {
            home: settings.home.clone(),
            runtime,
            busy: AtomicBool::new(false),
            pending: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            retrying: AtomicBool::new(false),
            report,
        })
    }

    /// Starts an automatic run, or asks for one right after the current run.
    pub fn start(self: &Arc<Self>) {
        // with no folder left, a run still empties the index of the last one removed
        let settings = Settings::load(&self.home);
        if (settings.tracked_folders.is_empty() && !settings.db_path().exists()) || self.cancel.load(Ordering::Relaxed) {
            return;
        }
        if self.busy.swap(true, Ordering::SeqCst) {
            self.pending.store(true, Ordering::SeqCst); // picked up right after the current run
            return;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("indexing".into()).spawn(move || {
            me.run();
            me.busy.store(false, Ordering::SeqCst);
            if me.pending.swap(false, Ordering::SeqCst) {
                me.start();
            }
        });
        if spawned.is_err() {
            self.busy.store(false, Ordering::SeqCst);
        }
    }

    /// Stops a run at its next step (Juno is quitting).
    pub fn stop(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn run(self: &Arc<Self>) {
        // without the engine or the search model, keyword search still works; meaning catches up on a later run
        let settings = Settings::load(&self.home);
        let embedder = Embedder::from_settings(&settings, self.runtime.clone()).filter(|e| e.available().is_none());
        let (mut shown, mut phase, mut reached) = (Instant::now(), "scanning", None);
        let working = |label, count, fraction| (self.report)(Report::Working(Working { label, count, fraction }));
        working(phase_label("scanning"), String::new(), None);
        let result = juno_core::update_with(
            &settings,
            embedder.as_ref(),
            &self.cancel,
            &mut |p| {
                // "done": the run's end is reported below. A step with nothing in it is passed over.
                if p.phase == "done" || (p.total == 0 && span(p.phase).is_some()) {
                    return;
                }
                reached = fraction(&p, reached);
                if p.phase != phase || shown.elapsed() >= Duration::from_millis(250) {
                    (shown, phase) = (Instant::now(), p.phase);
                    let count = if p.total > 0 && span(p.phase).is_some() { format!("{} of {}", p.done, p.total) } else { String::new() };
                    working(phase_label(p.phase), count, reached);
                }
            },
            true,
        );
        self.log(&match &result {
            Ok(summary) => format!("Indexed: {}", serde_json::to_string(summary).unwrap_or_default()),
            Err(error) => format!("Indexing failed: {error}"),
        });
        // read now, not when the run started: the switch counts from the moment it is flipped
        (self.report)(Report::Done(outcome(&result, Settings::load(&self.home).index_notifications)));
        if result.is_ok_and(|summary| summary.paused.as_deref() == Some("battery")) {
            self.retry_on_mains();
        }
    }

    /// While paused on battery: look every minute, and run again once the PC is on mains power.
    fn retry_on_mains(self: &Arc<Self>) {
        if self.retrying.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        let _ = std::thread::Builder::new().name("battery wait".into()).spawn(move || {
            while !me.cancel.load(Ordering::Relaxed) {
                std::thread::sleep(BATTERY_RETRY);
                if !on_battery() {
                    me.retrying.store(false, Ordering::SeqCst);
                    me.start();
                    return;
                }
            }
        });
    }

    fn log(&self, line: &str) {
        let folder = self.home.join("logs");
        let _ = std::fs::create_dir_all(&folder);
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(folder.join("juno-app.log")) {
            let _ = writeln!(file, "{} {line}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(count: usize, paths: &[&str]) -> Summary {
        Summary { indexed: count, indexed_paths: paths.iter().map(|p| p.to_string()).collect(), ..Summary::default() }
    }

    #[test]
    fn notices_name_the_files() {
        assert_eq!(notice(&summary(0, &[])), None);
        let text = |s: &Summary| notice(s).unwrap();
        assert_eq!(text(&summary(1, &["/docs/report.docx"])), ("Indexed 1 file".into(), "report.docx is ready to search.".into()));
        assert_eq!(text(&summary(2, &["/a.txt", "/b.txt"])).1, "a.txt and b.txt are ready to search.");
        assert_eq!(text(&summary(3, &["/a.txt", "/b.txt", "/c.txt"])).1, "a.txt, b.txt and c.txt are ready to search.");
        assert_eq!(text(&summary(12, &["/a.txt", "/b.txt", "/c.txt"])), ("Indexed 12 files".into(), "a.txt, b.txt and 10 more are ready to search.".into()));
        let paused = Summary { paused: Some("battery".into()), ..summary(1, &["/a.txt"]) };
        assert!(text(&paused).1.ends_with("The rest waits for mains power."));
        // Windows takes at most 255 characters of text
        let long = format!("/{}.txt", "x".repeat(250));
        assert!(text(&Summary { paused: Some("battery".into()), ..summary(9, &[&long, &long, &long]) }).1.encode_utf16().count() < 256);
    }

    #[test]
    fn the_switch_silences_the_notice_only() {
        let run = Ok(summary(1, &["/docs/report.docx"]));
        assert!(outcome(&run, true).notice.is_some());
        let quiet = outcome(&run, false);
        assert_eq!(quiet.notice, None);
        assert!(quiet.state.starts_with("Up to date"));
        // on unless settings.json says otherwise (a file from before the switch has no such key)
        let home = std::env::temp_dir().join(format!("juno-notify-{}", std::process::id()));
        assert!(Settings::load(&home).index_notifications);
        let off = serde_json::json!({"index_notifications": false});
        juno_core::settings::save_changes(&home, off.as_object().unwrap()).unwrap();
        assert!(!Settings::load(&home).index_notifications);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_bar_never_goes_back() {
        let mut reached = None;
        let mut at = |phase, done, total| {
            reached = fraction(&Progress { phase, done, total }, reached);
            reached
        };
        assert_eq!(at("scanning", 0, 0), None);
        assert_eq!(at("names", 40, 40), None);
        assert_eq!(at("indexing", 0, 40), Some(0.0));
        let mut last = 0.0;
        for (phase, done, total) in [
            ("indexing", 20, 40), ("indexing", 40, 40), ("embedding", 0, 900), ("embedding", 900, 900), ("reading pictures", 3, 4),
            ("reading pictures", 1, 50), // the passages OCR found, counted again under the same step
            ("embedding pictures", 4, 4), ("reading code", 0, 9), ("learning code", 5, 10), ("learning code", 10, 10),
        ] {
            let now = at(phase, done, total).unwrap();
            assert!(now >= last && now <= 1.0, "{phase} {done}/{total}: {now} after {last}");
            last = now;
        }
        assert_eq!(last, 1.0);
    }
}
