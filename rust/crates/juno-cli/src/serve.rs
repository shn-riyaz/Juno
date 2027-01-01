//! `juno-rs serve`: one long-lived process for the Mac app. JSON lines in on stdin, JSON lines out on stdout.
//!
//! The engine (and its model) stays loaded between requests, so a search does not pay for a start each time.
//!
//! In:  {"id":1,"cmd":"search","query":"...","limit":20,"per_file":3,"weak":false,"scope":"/path"}
//!      {"id":2,"cmd":"ask","question":"...","history":[{"role":"user","content":"..."}],"scope":null,"provider":null,"model":null,"allow_cloud":false}
//!      {"id":3,"cmd":"index","force":false,"background":true}
//!      {"cmd":"cancel","target":2}   {"cmd":"watch"}   {"cmd":"ping"}   {"cmd":"quit"}
//! Out: {"id":1,"type":"results","phase":"keyword"|"meaning","results":[...]}  then {"id":1,"type":"done"}
//!      {"id":2,"type":"token","text":"..."}  {"id":2,"type":"status","text":"..."}  {"id":2,"type":"answer","answer":{...}}
//!      {"type":"progress","label":"Reading files","count":"3 of 9","fraction":0.2}
//!      {"type":"indexed","state":"Up to date · checked at 14:05","notice":{"title":"...","text":"..."},"summary":{...}}
//!      any request can end with {"id":N,"type":"error","message":"..."}
//!
//! The process ends when stdin closes (the app is gone) and stops its engine first.

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use juno_core::ask::{self, Event, Question};
use juno_core::embed::{Embedder, QueryVectors};
use juno_core::indexer::{Progress, Summary};
use juno_core::providers::{self, Message};
use juno_core::runtime::Runtime;
use juno_core::watcher::FolderWatcher;
use juno_core::{Index, SearchOptions, Settings};
use serde_json::{json, Value};

const RETRY: Duration = Duration::from_secs(60);

struct State {
    home: std::path::PathBuf,
    runtime: Arc<Runtime>,
    out: Mutex<std::io::Stdout>,
    cancels: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    busy: AtomicBool,
    pending: AtomicBool,
    pending_force: AtomicBool,
    pending_background: AtomicBool,
    waiting: AtomicBool,
    quit: AtomicBool,
    watcher: Mutex<Option<FolderWatcher>>,
}

impl State {
    fn send(&self, value: Value) {
        let mut out = self.out.lock().unwrap();
        let _ = writeln!(out, "{value}");
        let _ = out.flush();
    }

    fn settings(&self) -> Settings {
        Settings::load(&self.home)
    }

    fn embedder(&self, settings: &Settings) -> Option<Embedder> {
        Embedder::from_settings(settings, self.runtime.clone()).filter(|e| e.available().is_none())
    }
}

pub fn run(home: std::path::PathBuf) -> Result<(), String> {
    let state = Arc::new(State {
        runtime: Runtime::new(&Settings::load(&home)),
        home,
        out: Mutex::new(std::io::stdout()),
        cancels: Mutex::new(HashMap::new()),
        busy: AtomicBool::new(false),
        pending: AtomicBool::new(false),
        pending_force: AtomicBool::new(false),
        pending_background: AtomicBool::new(true),
        waiting: AtomicBool::new(false),
        quit: AtomicBool::new(false),
        watcher: Mutex::new(None),
    });
    state.send(json!({"type": "ready", "pid": std::process::id()}));
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let request: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                state.send(json!({"type": "error", "message": format!("not JSON: {e}")}));
                continue;
            }
        };
        let id = request["id"].as_u64().unwrap_or(0);
        match request["cmd"].as_str().unwrap_or("") {
            "ping" => state.send(json!({"id": id, "type": "pong"})),
            "quit" => break,
            "cancel" => {
                if let Some(flag) = state.cancels.lock().unwrap().get(&request["target"].as_u64().unwrap_or(0)) {
                    flag.store(true, Ordering::SeqCst);
                }
            }
            "watch" => watch(&state),
            "index" => kick(&state, request["background"].as_bool().unwrap_or(false), request["force"].as_bool().unwrap_or(false)),
            cmd @ ("search" | "ask") => {
                let flag = Arc::new(AtomicBool::new(false));
                state.cancels.lock().unwrap().insert(id, flag.clone());
                let (state, cmd) = (state.clone(), cmd.to_string());
                let _ = std::thread::Builder::new().name(cmd.clone()).spawn(move || {
                    let result = if cmd == "search" { search(&state, id, &request, &flag) } else { answer(&state, id, &request, &flag) };
                    if let Err(message) = result {
                        state.send(json!({"id": id, "type": "error", "message": message}));
                    }
                    state.send(json!({"id": id, "type": "done", "cancelled": flag.load(Ordering::SeqCst)}));
                    state.cancels.lock().unwrap().remove(&id);
                });
            }
            other => state.send(json!({"id": id, "type": "error", "message": format!("unknown command: {other}")})),
        }
    }
    state.quit.store(true, Ordering::SeqCst);
    for flag in state.cancels.lock().unwrap().values() {
        flag.store(true, Ordering::SeqCst);
    }
    *state.watcher.lock().unwrap() = None;
    state.runtime.stop_all();
    Ok(())
}

/// Names and text first (no engine needed), then the same search again with meaning. A search that was cancelled
/// in between says nothing more.
fn search(state: &State, id: u64, request: &Value, cancel: &AtomicBool) -> Result<(), String> {
    let settings = state.settings();
    let query = request["query"].as_str().unwrap_or("").to_string();
    let mut options = SearchOptions::default();
    if let Some(n) = request["limit"].as_u64().filter(|n| *n > 0) {
        options.limit = n as usize;
    }
    if let Some(n) = request["per_file"].as_u64().filter(|n| *n > 0) {
        options.per_file = n as usize;
    }
    options.include_weak = request["weak"].as_bool().unwrap_or(false);
    let index = Index::open(&settings).map_err(|e| e.to_string())?;
    let keyword = index.search(&query, &options, None).map_err(|e| e.to_string())?;
    if cancel.load(Ordering::SeqCst) {
        return Ok(());
    }
    state.send(json!({"id": id, "type": "results", "phase": "keyword", "results": keyword}));
    if let Some(embedder) = state.embedder(&settings) {
        let results = index.search(&query, &options, Some(&embedder as &dyn QueryVectors)).map_err(|e| e.to_string())?;
        if !cancel.load(Ordering::SeqCst) {
            state.send(json!({"id": id, "type": "results", "phase": "meaning", "results": results}));
        }
    }
    Ok(())
}

fn answer(state: &State, id: u64, request: &Value, cancel: &AtomicBool) -> Result<(), String> {
    let settings = state.settings();
    let embedder = state.embedder(&settings);
    let provider = providers::for_settings(&settings, state.runtime.clone(), request["provider"].as_str(), request["model"].as_str());
    let mut cloud_ok = settings.cloud_ok.clone();
    if request["allow_cloud"].as_bool().unwrap_or(false) && provider.cloud() && !cloud_ok.iter().any(|k| k == provider.kind()) {
        cloud_ok.push(provider.kind().to_string());
    }
    providers::ensure_cloud_consent(provider.as_ref(), &cloud_ok).map_err(|e| e.to_string())?;
    let index = Index::open(&settings).map_err(|e| e.to_string())?;
    let history: Vec<Message> = serde_json::from_value(request["history"].clone()).unwrap_or_default();
    let question = request["question"].as_str().unwrap_or("");
    let q = Question { question, history: &history, only_path: request["scope"].as_str(), beyond: settings.answer_beyond_files };
    let mut on_event = |event: Event| match event {
        Event::Token(text) => state.send(json!({"id": id, "type": "token", "text": text})),
        Event::Status(text) => state.send(json!({"id": id, "type": "status", "text": text})),
        _ => {}
    };
    let meaning = embedder.as_ref().map(|e| e as &dyn QueryVectors);
    let result = ask::ask(&index, provider.as_ref(), meaning, &q, &mut on_event, &|| cancel.load(Ordering::SeqCst)).map_err(|e| e.to_string())?;
    state.send(json!({"id": id, "type": "answer", "answer": result}));
    Ok(())
}

/// Folders' changes start a background run (after the watcher's quiet time).
fn watch(state: &Arc<State>) {
    let settings = state.settings();
    let mut held = state.watcher.lock().unwrap();
    if !settings.auto_index || settings.tracked_folders.is_empty() {
        *held = None;
        return;
    }
    let watcher = held.get_or_insert_with(|| {
        let me = state.clone();
        FolderWatcher::new(juno_core::watcher::DEBOUNCE, &[settings.home.clone()], move || kick(&me, true, false))
    });
    for problem in watcher.set_roots(&settings.tracked_folders) {
        state.send(json!({"type": "warning", "message": problem}));
    }
}

/// One run at a time: a request during a run is done right after it.
fn kick(state: &Arc<State>, background: bool, force: bool) {
    let settings = state.settings();
    if state.quit.load(Ordering::SeqCst) {
        return;
    }
    if settings.tracked_folders.is_empty() && !settings.db_path().exists() {
        state.send(json!({"type": "indexed", "state": "Up to date · nothing to index yet"}));
        return;
    }
    if state.busy.swap(true, Ordering::SeqCst) {
        if force {
            state.pending_force.store(true, Ordering::SeqCst);
        }
        if !background {
            state.pending_background.store(false, Ordering::SeqCst);
        }
        state.pending.store(true, Ordering::SeqCst);
        return;
    }
    let me = state.clone();
    let spawned = std::thread::Builder::new().name("indexing".into()).spawn(move || {
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_index(&me, background, force)));
        if panicked.is_err() {
            me.send(json!({"type": "indexed", "state": "Indexing stopped unexpectedly — try Rescan"}));
        }
        me.busy.store(false, Ordering::SeqCst);
        if me.pending.swap(false, Ordering::SeqCst) {
            let force = me.pending_force.swap(false, Ordering::SeqCst);
            let background = me.pending_background.swap(true, Ordering::SeqCst);
            kick(&me, background, force);
        }
    });
    if spawned.is_err() {
        state.busy.store(false, Ordering::SeqCst);
    }
}

fn run_index(state: &Arc<State>, background: bool, force: bool) {
    let settings = state.settings();
    if background && settings.game_auto_pause && !force {
        if let Some(reason) = juno_core::win_native::user_busy_reason() {
            state.send(json!({"type": "indexed", "state": format!("Paused while in {reason} mode · retrying shortly"), "paused": reason}));
            retry(state, |s| !settings_pause(s));
            return;
        }
    }
    struct Background(bool);
    impl Drop for Background {
        fn drop(&mut self) {
            if self.0 {
                juno_core::win_native::set_thread_background(false);
            }
        }
    }
    let _background = Background(background && settings.eco_qos);
    if _background.0 {
        juno_core::win_native::set_thread_background(true);
    }
    let embedder = state.embedder(&settings);
    let cancel = AtomicBool::new(state.quit.load(Ordering::SeqCst));
    let (mut shown, mut phase, mut reached) = (Instant::now(), "scanning", None);
    let send = |label: &str, count: String, fraction: Option<f32>| state.send(json!({"type": "progress", "label": label, "count": count, "fraction": fraction}));
    send(phase_label("scanning"), String::new(), None);
    let result = juno_core::indexer::update_full(
        &settings,
        embedder.as_ref(),
        &cancel,
        &mut |p: Progress| {
            if p.phase == "done" || (p.total == 0 && span(p.phase).is_some()) {
                return;
            }
            reached = fraction(&p, reached);
            if p.phase != phase || shown.elapsed() >= Duration::from_millis(250) {
                (shown, phase) = (Instant::now(), p.phase);
                let count = if p.total > 0 && span(p.phase).is_some() { format!("{} of {}", p.done, p.total) } else { String::new() };
                send(phase_label(p.phase), count, reached);
            }
        },
        background,
        force,
    );
    let notify = state.settings().index_notifications;
    match &result {
        Ok(summary) => {
            let text = match summary.paused.as_deref() {
                Some("battery") => "On battery: names and text are searchable, the rest waits for mains power".to_string(),
                Some(_) => "Paused while you are in a full-screen app or a call: names and text are searchable".to_string(),
                None => format!("Up to date · checked at {}", chrono::Local::now().format("%H:%M")),
            };
            let notice = if notify { notice(summary) } else { None };
            state.send(json!({
                "type": "indexed", "state": text, "paused": summary.paused, "summary": summary,
                "notice": notice.map(|(title, text)| json!({"title": title, "text": text})),
            }));
        }
        Err(error) => state.send(json!({"type": "indexed", "state": format!("Indexing failed: {error}"), "error": error})),
    }
    match result.ok().and_then(|s| s.paused).as_deref() {
        Some("battery") => retry(state, |s| !juno_core::indexer::on_battery() || s.settings().index_on_battery),
        Some(_) => retry(state, |s| !settings_pause(s)),
        None => {}
    }
}

fn settings_pause(state: &State) -> bool {
    state.settings().game_auto_pause && juno_core::win_native::user_busy_reason().is_some()
}

/// Checks every minute, and starts the run again when `ready`.
fn retry(state: &Arc<State>, ready: fn(&State) -> bool) {
    if state.waiting.swap(true, Ordering::SeqCst) {
        return;
    }
    let me = state.clone();
    let _ = std::thread::Builder::new().name("wait".into()).spawn(move || {
        while !me.quit.load(Ordering::SeqCst) {
            std::thread::sleep(RETRY);
            if ready(&me) {
                me.waiting.store(false, Ordering::SeqCst);
                kick(&me, true, false);
                return;
            }
        }
        me.waiting.store(false, Ordering::SeqCst);
    });
}

fn phase_label(phase: &str) -> &str {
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

/// The part of the bar each step fills; the bar may jump ahead but never goes back.
fn span(phase: &str) -> Option<(f32, f32)> {
    Some(match phase {
        "indexing" => (0.0, 0.35),
        "embedding" => (0.35, 0.65),
        "reading pictures" => (0.65, 0.85),
        "embedding pictures" => (0.85, 0.92),
        "reading code" => (0.92, 0.94),
        "learning code" => (0.94, 1.0),
        _ => return None,
    })
}

fn fraction(p: &Progress, reached: Option<f32>) -> Option<f32> {
    let Some((from, to)) = span(p.phase) else { return reached };
    let share = if p.total == 0 { 1.0 } else { (p.done as f32 / p.total as f32).min(1.0) };
    Some((from + (to - from) * share).max(reached.unwrap_or(0.0)))
}

fn file_name(path: &str) -> String {
    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string());
    if name.chars().count() <= 60 {
        name
    } else {
        name.chars().take(59).collect::<String>() + "…"
    }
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
        let until = if summary.paused.as_deref() == Some("battery") { "for mains power" } else { "until you are done" };
        format!("{files} {ready} ready to search by name and text. The rest waits {until}.")
    } else {
        format!("{files} {ready} ready to search.")
    };
    Some((format!("Indexed {count} file{}", if count == 1 { "" } else { "s" }), text))
}
