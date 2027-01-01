//! Juno's panel in Rust: single-instance mutex, shared named-pipe MCP daemon, tray, global hotkey fallback chain,
//! foreground Explorer & File Open/Save dialog context, filter chips, hybrid search, picture previews, drag-out,
//! Ask Juno, and opt-in clipboard memory.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

mod ask;
mod dialogs;
mod engine;
mod indexing;
mod rich;
mod settings_ui;
mod setup_ui;
mod tools_ui;
mod updates;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{mpsc, Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use juno_core::clip_memory;
use juno_core::embed::{Embedder, Ready};
use juno_core::index::{new_shared_matrix, SharedMatrix};
use juno_core::paths;
use juno_core::runtime::Runtime;
use juno_core::win_native::{self, ForegroundContext};
use juno_core::{data_home, opener, Excerpt, LiveIndex, SearchOptions, SearchResult, Settings};
use regex::Regex;
use serde_json::{json, Value};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{Color, ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};

const PANEL_W: f32 = 780.0;
const FULL_H: f32 = 600.0;
const MARGIN: f32 = 46.0;
const HEADER_H: f32 = 28.0;
const ROW_H: f32 = 46.0;
const ACTION_ROW_H: f32 = 34.0;
const LIMIT: usize = 24;
const EXCERPT_CHARS: usize = 2400;
const HOTKEY_FALLBACKS: [&str; 3] = ["Ctrl+Alt+K", "Ctrl+Alt+A", "Ctrl+Alt+Shift+L"];

const CHIPS: [(&str, &str); 9] = [
    ("all", "All"),
    ("docs", "Docs"),
    ("pdf", "PDF"),
    ("slides", "Slides"),
    ("sheets", "Sheets"),
    ("images", "Images"),
    ("videos", "Videos"),
    ("code", "Code"),
    ("clips", "Clips"),
];

#[derive(Clone, Default)]
struct ActiveFilter {
    kind: String, // "all" | "docs" | "pdf" | "slides" | "sheets" | "images" | "videos" | "code" | "clips"
    recent_days: Option<u64>,
    scope_folder: Option<String>,
    /// the file "similar: name" in the search bar stands for
    similar: Option<String>,
}

enum Job {
    Search(u64, String, ActiveFilter),
    Meaning(u64, String, ActiveFilter, Result<Vec<f32>, String>),
    Excerpt(u64, String, i64),
    Refresh,
}

struct PictureJob {
    shown: Pictured,
    width: usize,
    height: usize,
}

#[derive(Clone, PartialEq)]
struct Pictured {
    path: String,
    moment: u64,
}

struct State {
    generation: u64,
    query: String,
    found: Vec<SearchResult>,
    notes: Vec<String>,
    shown: Vec<SearchResult>,
    places: Vec<(f32, f32)>,
    weak_open: bool,
    selected: i32,
    excerpt_generation: u64,
    presented: u64,
    open: bool,
    jobs: Option<mpsc::Sender<Job>>,
    pictures: Option<mpsc::Sender<PictureJob>>,
    pictured: Option<Pictured>,
    star_home: Option<PathBuf>,
    last_blur_hide: Option<Instant>,
    fg_context: ForegroundContext,
    filter: ActiveFilter,
    expand_gen: u64,
    hide_gen: u64,
    mcp_activity_gen: u64,
    expand_timer: Option<Timer>,
    hide_timer: Option<Timer>,
    mcp_timer: Option<Timer>,
    home: PathBuf,
}

impl Default for State {
    fn default() -> Self {
        Self {
            generation: 0,
            query: String::new(),
            found: vec![],
            notes: vec![],
            shown: vec![],
            places: vec![],
            weak_open: false,
            selected: -1,
            excerpt_generation: 0,
            presented: 0,
            open: false,
            jobs: None,
            pictures: None,
            pictured: None,
            star_home: None,
            last_blur_hide: None,
            fg_context: ForegroundContext::default(),
            filter: ActiveFilter { kind: "all".into(), recent_days: None, scope_folder: None, similar: None },
            expand_gen: 0,
            hide_gen: 0,
            mcp_activity_gen: 0,
            expand_timer: None,
            hide_timer: None,
            mcp_timer: None,
            home: PathBuf::new(),
        }
    }
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
    static INDEXING: Cell<bool> = const { Cell::new(false) };
    static HOTKEYS: RefCell<(Option<global_hotkey::GlobalHotKeyManager>, Option<global_hotkey::hotkey::HotKey>)> = const { RefCell::new((None, None)) };
    static UPDATE_MENU: RefCell<Option<tray_icon::menu::Menu>> = const { RefCell::new(None) };
    static TRAY_HANDLE: RefCell<Option<tray_icon::TrayIcon>> = const { RefCell::new(None) };
    static ACTIVE_HOTKEY: RefCell<String> = const { RefCell::new(String::new()) };
    static MEMORY_MENU_ITEM: RefCell<Option<tray_icon::menu::CheckMenuItem>> = const { RefCell::new(None) };
    static PAUSE_MENU_ITEM: RefCell<Option<tray_icon::menu::CheckMenuItem>> = const { RefCell::new(None) };
}

const GET_UPDATE: &str = "get-update";

fn send(job: Job) {
    STATE.with_borrow(|s| {
        if let Some(jobs) = &s.jobs {
            let _ = jobs.send(job);
        }
    });
}

// ------------------------------------------------------------------ filter chips & search options

fn kind_suffixes(kind: &str) -> Option<HashSet<String>> {
    let list: &[&str] = match kind {
        "docs" => &[".docx", ".doc", ".txt", ".md", ".markdown", ".rtf", ".odt", ".rst", ".log", ".html", ".htm", ".eml", ".msg"],
        "pdf" => &[".pdf"],
        "slides" => &[".pptx", ".ppt", ".key"],
        "sheets" => &[".xlsx", ".xls", ".csv", ".tsv", ".ods"],
        "images" => &[".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff"],
        "videos" => &[".mp4", ".mkv", ".mov", ".avi", ".webm", ".m4v", ".wmv", ".mpeg", ".mpg"],
        "code" => juno_core::code_index::CODE_SUFFIXES,
        _ => return None,
    };
    Some(list.iter().map(|s| s.to_string()).collect())
}

fn build_options(filter: &ActiveFilter) -> SearchOptions {
    let modified_after = filter.recent_days.map(|days| {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);
        (now - days as f64 * 86_400.0) * 1e9
    });
    SearchOptions {
        limit: LIMIT,
        include_weak: true,
        suffixes: kind_suffixes(&filter.kind),
        modified_after,
        path: filter.scope_folder.clone(),
        ..SearchOptions::default()
    }
}

fn update_chips(ui: &Panel) {
    let (active_kind, recent_days, fg, scope_active) = STATE.with_borrow(|s| {
        (
            s.filter.kind.clone(),
            s.filter.recent_days,
            s.fg_context.clone(),
            s.filter.scope_folder.is_some(),
        )
    });
    let mut rows: Vec<FilterChip> = CHIPS
        .iter()
        .map(|(id, label)| FilterChip {
            id: (*id).into(),
            label: (*label).into(),
            active: active_kind == *id,
        })
        .collect();
    rows.push(FilterChip {
        id: "date".into(),
        label: if recent_days.is_some() { "30d ✓" } else { "30d" }.into(),
        active: recent_days.is_some(),
    });
    ui.set_chips(ModelRc::new(VecModel::from(rows)));

    if let Some(dialog) = fg.file_dialog {
        let name = if dialog.app.is_empty() { "dialog".to_string() } else { dialog.app };
        ui.set_attach_label(format!("Attach to {name}").into());
    } else {
        ui.set_attach_label("".into());
    }
    if let Some(folder) = fg.explorer_folder {
        let name = folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| folder.to_string_lossy().into_owned());
        ui.set_scope_folder_label(format!("in: {name}").into());
        ui.set_scope_folder_active(scope_active);
    } else {
        ui.set_scope_folder_label("".into());
        ui.set_scope_folder_active(false);
    }
}

/// Strips `in:here` token if present and returns `(clean_query, wants_here)`.
fn parse_in_here(raw: &str) -> (String, bool) {
    let mut wants = false;
    let parts: Vec<&str> = raw
        .split_whitespace()
        .filter(|tok| {
            if tok.eq_ignore_ascii_case("in:here") {
                wants = true;
                false
            } else {
                true
            }
        })
        .collect();
    (parts.join(" "), wants)
}

fn memory_to_result(hit: clip_memory::MemoryHit) -> SearchResult {
    if hit.kind == "bookmark" || hit.kind == "note" {
        let bookmark = hit.kind == "bookmark";
        let mut lines = hit.text.lines();
        let title: String = lines.next().unwrap_or("").chars().take(120).collect();
        return SearchResult {
            segment_id: hit.id,
            path: if bookmark { format!("{LINK}{}", hit.image_path.unwrap_or_default()) } else { format!("memory://{}", hit.id) },
            filename: title,
            folder: hit.source_app.clone(),
            kind: format!("{}_memory", hit.kind),
            file_type: if bookmark { "web".into() } else { "note".into() },
            location: hit.source_app,
            snippet: if bookmark { lines.collect::<Vec<_>>().join(" · ") } else { hit.text },
            score: hit.score,
            keyword_rank: None,
            semantic_rank: None,
            semantic_similarity: Some(hit.score),
            size: 0,
            modified: String::new(),
            weak: false,
            notes: vec![],
            loc: serde_json::Map::new(),
        };
    }
    let is_shot = hit.kind == "screenshot";
    let file_path = hit.image_path.clone().unwrap_or_default();
    let filename = if is_shot && !file_path.is_empty() {
        Path::new(&file_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Screenshot".into())
    } else if !hit.source_app.is_empty() {
        format!("Copied from {}", hit.source_app)
    } else {
        "Clipboard entry".into()
    };
    let modified = chrono::DateTime::from_timestamp(hit.created_at as i64, 0)
        .map(|dt| dt.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default();
    SearchResult {
        segment_id: hit.id,
        path: if file_path.is_empty() { format!("memory://{}", hit.id) } else { file_path },
        filename,
        folder: if is_shot { "Screenshots".into() } else { "Clipboard".into() },
        kind: if is_shot { "screenshot_memory".into() } else { "clipboard_memory".into() },
        file_type: if is_shot { "png".into() } else { "clip".into() },
        location: if is_shot { "Screenshot".into() } else { "Clipboard".into() },
        snippet: hit.text,
        score: hit.score,
        keyword_rank: None,
        semantic_rank: None,
        semantic_similarity: Some(hit.score),
        size: 0,
        modified,
        weak: false,
        notes: vec![],
        loc: serde_json::Map::new(),
    }
}

/// A bookmark's path in a result: this, then its address.
const LINK: &str = "memory://link:";
const PERSONAL: usize = 4;

/// Adds the bookmarks and notes that match, after the files.
fn add_personal(home: &Path, query: &str, filter: &ActiveFilter, vector: Option<&[f32]>, results: &mut Vec<SearchResult>) {
    if filter.kind != "all" || filter.scope_folder.is_some() || filter.recent_days.is_some() || query.trim().chars().count() < 2 || !Settings::load(home).personal_sources {
        return;
    }
    let found: Vec<SearchResult> = clip_memory::search_personal(home, query, PERSONAL, vector).into_iter().map(memory_to_result).collect();
    let strong = results.iter().position(|r| r.weak).unwrap_or(results.len());
    results.splice(strong..strong, found);
}

/// What a query for files like another one starts with.
const SIMILAR: &str = "similar:";

/// Files whose content is closest to ``path``'s (the mean of its vectors), without the file itself.
fn similar_files(index: &juno_core::Index, path: &str, filter: &ActiveFilter) -> Result<(Vec<SearchResult>, Vec<String>), String> {
    let path = path.trim().trim_matches('"');
    let Some(vector) = index.file_vector(path) else {
        return Ok((vec![], vec!["Juno has no meaning data for this file yet, so it can’t look for similar ones".into()]));
    };
    // no words: only the meaning decides
    let query = "\u{2248}".to_string();
    let ready = Ready { query: query.clone(), vector: Ok(vector) };
    let (mut results, notes) = index.search_with_notes(&query, &SearchOptions { per_file: 1, ..build_options(filter) }, Some(&ready)).map_err(|e| e.to_string())?;
    let own = paths::canonical(path);
    results.retain(|r| paths::normcase(&r.path) != own);
    results.iter_mut().for_each(|r| r.weak = false); // closest first; "weak" is about words
    Ok((results, notes))
}

// ------------------------------------------------------------------ the worker

fn worker(
    home: PathBuf,
    shared: SharedMatrix,
    jobs: mpsc::Receiver<Job>,
    meaning: Option<mpsc::Sender<(u64, String, ActiveFilter)>>,
    ui: slint::Weak<Panel>,
) {
    let mut index = LiveIndex::new_shared(&home, shared);
    let count = |index: &mut LiveIndex| match index.get() {
        Ok(index) => {
            let n = index.file_count();
            format!("{n} file{}", if n == 1 { "" } else { "s" })
        }
        Err(_) => String::new(),
    };
    let status = count(&mut index);
    let _ = ui.upgrade_in_event_loop(move |ui| ui.set_status(status.into()));
    let mut latest = 0u64;
    while let Ok(first) = jobs.recv() {
        let (mut search, mut vector, mut excerpt, mut refresh) = (None, None, None, false);
        for job in std::iter::once(first).chain(jobs.try_iter()) {
            match job {
                Job::Refresh => refresh = true,
                Job::Search(..) => search = Some(job),
                Job::Meaning(..) => vector = Some(job),
                Job::Excerpt(..) => excerpt = Some(job),
            }
        }
        if refresh {
            let status = count(&mut index);
            let _ = ui.upgrade_in_event_loop(move |ui| {
                if !INDEXING.with(Cell::get) {
                    ui.set_status(status.into());
                }
            });
        }
        if let Some(Job::Search(generation, raw_query, filter)) = search {
            latest = generation;
            if filter.kind == "clips" {
                let hits = clip_memory::search(&home, None, &raw_query, LIMIT, None);
                let results: Vec<SearchResult> = hits.into_iter().map(memory_to_result).collect();
                let notes = if !Settings::load(&home).clip_memory && results.is_empty() {
                    vec!["Clipboard memory is off (Settings → Advanced → Privacy & Windows)".into()]
                } else {
                    vec![]
                };
                if let Some(meaning) = &meaning {
                    let _ = meaning.send((generation, raw_query.clone(), filter.clone()));
                }
                let _ = ui.upgrade_in_event_loop(move |ui| show_results(&ui, generation, raw_query, Ok((results, notes)), false));
                continue;
            }
            if let Some(path) = filter.similar.as_deref() {
                let found = match index.get() {
                    Ok(idx) => similar_files(idx, path, &filter),
                    Err(error) => Err(error.to_string()),
                };
                let _ = ui.upgrade_in_event_loop(move |ui| show_results(&ui, generation, raw_query, found, true));
                continue;
            }
            let (clean_q, _) = parse_in_here(&raw_query);
            let options = build_options(&filter);
            let found = match index.get() {
                Ok(idx) => idx
                    .search_with_notes(&clean_q, &options, None)
                    .map(|(mut res, notes)| {
                        add_personal(&home, &clean_q, &filter, None, &mut res);
                        (res, notes)
                    })
                    .map_err(|e| e.to_string()),
                Err(error) => Err(error.to_string()),
            };
            match (&meaning, &found) {
                (Some(meaning), Ok((results, _))) if !clean_q.trim().is_empty() => {
                    let _ = meaning.send((generation, raw_query.clone(), filter.clone()));
                    if results.iter().any(|r| !r.weak) {
                        let _ = ui.upgrade_in_event_loop(move |ui| show_results(&ui, generation, raw_query, found, false));
                    } else {
                        // Clear stale results from the previous query immediately so Enter never opens the wrong file!
                        let _ = ui.upgrade_in_event_loop(move |ui| show_searching_by_meaning(&ui, generation, raw_query));
                    }
                }
                _ => {
                    let _ = ui.upgrade_in_event_loop(move |ui| show_results(&ui, generation, raw_query, found, false));
                }
            }
        }
        if let Some(Job::Meaning(generation, raw_query, filter, vector)) = vector {
            if generation == latest {
                if filter.kind == "clips" {
                    let qvec = vector.ok();
                    let hits = clip_memory::search(&home, None, &raw_query, LIMIT, qvec.as_deref());
                    let results: Vec<SearchResult> = hits.into_iter().map(memory_to_result).collect();
                    let _ = ui.upgrade_in_event_loop(move |ui| show_results(&ui, generation, raw_query, Ok((results, vec![])), true));
                    continue;
                }
                let (clean_q, _) = parse_in_here(&raw_query);
                let options = build_options(&filter);
                let ready = Ready { query: clean_q.clone(), vector };
                let found = match index.get() {
                    Ok(idx) => idx
                        .search_with_notes(&clean_q, &options, Some(&ready))
                        .map(|(mut res, notes)| {
                            add_personal(&home, &clean_q, &filter, ready.vector.as_deref().ok(), &mut res);
                            (res, notes)
                        })
                        .map_err(|e| e.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                let _ = ui.upgrade_in_event_loop(move |ui| show_results(&ui, generation, raw_query, found, true));
            }
        }
        if let Some(Job::Excerpt(generation, path, segment)) = excerpt {
            let text = if path.starts_with("memory://") {
                Err("Memory entry".into())
            } else {
                match index.get() {
                    Ok(index) => index.excerpt(&path, Some(segment), EXCERPT_CHARS),
                    Err(error) => Err(error.to_string()),
                }
            };
            let _ = ui.upgrade_in_event_loop(move |ui| show_excerpt(&ui, generation, text));
        }
    }
}

fn picture_thread(home: PathBuf, jobs: mpsc::Receiver<PictureJob>, ui: slint::Weak<Panel>) {
    while let Ok(first) = jobs.recv() {
        let PictureJob { shown, width, height } = jobs.try_iter().last().unwrap_or(first);
        let picture = juno_core::media::preview(&home, shown.path.as_ref(), shown.moment as f64 / 1000.0, width, height)
            .map(|p| slint::SharedPixelBuffer::<slint::Rgb8Pixel>::clone_from_slice(&p.data, p.w as u32, p.h as u32));
        let _ = ui.upgrade_in_event_loop(move |ui| show_picture(&ui, &shown, picture.ok()));
    }
}

/// Asks the search server for each query's vector. Warms the runtime on its own thread so typing never stalls!
fn meaning_thread(
    home: PathBuf,
    runtime: Arc<Runtime>,
    queries: mpsc::Receiver<(u64, String, ActiveFilter)>,
    worker: mpsc::Sender<Job>,
) {
    let make = |settings: &Settings| Embedder::from_settings(settings, runtime.clone()).filter(|e| e.available().is_none());
    let mut embedder = make(&Settings::load(&home));
    if embedder.is_some() {
        let rt = runtime.clone();
        let _ = std::thread::Builder::new().name("meaning-warmup".into()).spawn(move || {
            let _ = rt.wake();
        });
    }
    let mut looked = Instant::now();
    while let Ok(first) = queries.recv() {
        let (generation, query, filter) = queries.try_iter().last().unwrap_or(first);
        let settings = Settings::load(&home);
        let (clean_q, _) = parse_in_here(&query);
        let vector = if !settings.embed_enabled {
            embedder = None;
            Err("search by meaning is off".to_string())
        } else {
            if embedder.is_none() && looked.elapsed() >= Duration::from_secs(5) {
                looked = Instant::now();
                embedder = make(&settings);
            }
            match &embedder {
                Some(e) => {
                    let found = e.embed_query(&clean_q).map(|v| v.into_iter().map(|x| x as f32).collect());
                    if found.is_err() && e.available().is_some() {
                        embedder = None;
                    }
                    found
                }
                None => Err("the search model is not on this PC".to_string()),
            }
        };
        if worker.send(Job::Meaning(generation, query, filter, vector)).is_err() {
            break;
        }
    }
}

// ------------------------------------------------------------------ results

static MARKUP: LazyLock<[Regex; 3]> = LazyLock::new(|| {
    [
        Regex::new(r"(^|\s)#{1,6}\s+").unwrap(),
        Regex::new(r"\*\*|__|`+").unwrap(),
        Regex::new(r"(?:\s*\|\s*)+").unwrap(),
    ]
});

fn subtitle(result: &SearchResult) -> String {
    let mut location = result.location.as_str();
    if ["line ", "lines ", "paragraph ", "paragraphs "].iter().any(|p| location.starts_with(p)) {
        location = "";
    }
    let [heading, marks, pipes] = &*MARKUP;
    let text = heading.replace_all(&result.snippet, "$1 ");
    let text = marks.replace_all(&text, " ");
    let text = pipes.replace_all(&text, " · ");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = text.trim_matches(|c| c == ' ' || c == '·');
    [location, text].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" — ")
}

const IMAGES: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "gif", "tif", "tiff"];
const VIDEOS: &[&str] = &["mp4", "mkv", "mov", "avi", "webm", "m4v", "wmv", "mpeg", "mpg"];
const GROUPS: [&str; 8] = ["Documents", "PDF Documents", "Presentations", "Spreadsheets", "Images", "Videos", "Memory", "Bookmarks & Notes"];

fn is_memory(result: &SearchResult) -> bool {
    result.kind.ends_with("_memory")
}

fn pictured(result: &SearchResult) -> Option<Pictured> {
    if result.path.starts_with("memory://") {
        return None;
    }
    let kind = result.file_type.to_lowercase();
    let seconds = result.loc.get("seconds").and_then(|s| s.as_f64()).unwrap_or(0.0);
    (IMAGES.contains(&kind.as_str()) || VIDEOS.contains(&kind.as_str()))
        .then(|| Pictured { path: result.path.clone(), moment: (seconds.max(0.0) * 1000.0) as u64 })
}

fn group(result: &SearchResult) -> &'static str {
    if result.kind == "bookmark_memory" || result.kind == "note_memory" {
        return "Bookmarks & Notes";
    }
    if is_memory(result) {
        return "Memory";
    }
    match result.file_type.as_str() {
        "pdf" => "PDF Documents",
        "pptx" => "Presentations",
        "xlsx" | "csv" => "Spreadsheets",
        t if IMAGES.contains(&t) => "Images",
        t if VIDEOS.contains(&t) => "Videos",
        _ => "Documents",
    }
}

fn badge(file_type: &str) -> (SharedString, Color) {
    let rgb = |r, g, b| Color::from_rgb_u8(r, g, b);
    let tint = match file_type {
        "pdf" => rgb(229, 72, 77),
        "doc" | "docx" | "rtf" | "odt" => rgb(59, 130, 246),
        "ppt" | "pptx" | "key" => rgb(234, 108, 40),
        "xls" | "xlsx" | "csv" | "ods" => rgb(34, 165, 89),
        "html" | "htm" | "xml" => rgb(232, 93, 58),
        "json" | "yaml" | "yml" | "toml" | "ini" => rgb(202, 150, 20),
        "clip" | "web" => rgb(14, 165, 233),
        "note" => rgb(234, 179, 8),
        "py" | "rs" | "js" | "ts" | "java" | "c" | "cpp" | "h" | "cs" | "go" | "rb" | "php" | "sh" | "ps1" => rgb(99, 102, 241),
        t if IMAGES.contains(&t) => rgb(168, 85, 247),
        t if VIDEOS.contains(&t) => rgb(219, 39, 119),
        _ => rgb(128, 128, 142),
    };
    let label: String = if file_type.is_empty() { "FILE".into() } else { file_type.to_uppercase().chars().take(4).collect() };
    (label.into(), tint)
}

fn meta(result: &SearchResult) -> String {
    if is_memory(result) {
        return [result.location.clone(), result.modified.clone()]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");
    }
    let nice = paths::format_bytes(result.size.max(0) as u64);
    let date: String = result.modified.chars().take(10).collect();
    [result.file_type.to_uppercase(), nice, result.location.clone(), date]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

fn show_searching_by_meaning(ui: &Panel, generation: u64, query: String) {
    let matched = STATE.with_borrow_mut(|s| {
        if generation != s.generation {
            return false;
        }
        s.query = query;
        s.found.clear();
        s.shown.clear();
        s.places.clear();
        s.selected = -1;
        s.pictured = None;
        s.excerpt_generation += 1;
        true
    });
    if !matched {
        return;
    }
    ui.set_rows(ModelRc::new(VecModel::default()));
    ui.set_rows_height(0.0);
    ui.set_selected(-1);
    ui.set_preview(Preview::default());
    ui.set_message("Searching by meaning…".into());
    ui.set_message_action("".into());
    expand(ui, true);
}

fn show_results(
    ui: &Panel,
    generation: u64,
    query: String,
    found: Result<(Vec<SearchResult>, Vec<String>), String>,
    refined: bool,
) {
    let current = STATE.with_borrow_mut(|s| {
        if generation != s.generation {
            return None;
        }
        if query != s.query {
            s.weak_open = false;
        }
        let update = refined && s.presented == generation;
        s.presented = generation;
        s.query = query;
        match found {
            Ok((results, notes)) => {
                s.found = results;
                s.notes = notes;
                ui.set_message("".into());
                ui.set_message_action("".into());
            }
            Err(error) => {
                s.found.clear();
                s.notes.clear();
                ui.set_message(error.into());
                ui.set_message_action("".into());
            }
        }
        Some(update)
    });
    if let Some(update) = current {
        present(ui, !update);
    }
}

fn folder_label(folder: &str) -> String {
    let after_root: String = folder.split(" › ").skip(1).collect::<Vec<_>>().join(" › ");
    if after_root.is_empty() {
        folder.to_string()
    } else {
        after_root
    }
}

fn present(ui: &Panel, fresh: bool) {
    let select = STATE.with_borrow_mut(|s| {
        let previous = (s.selected >= 0).then(|| s.shown.get(s.selected as usize).map(|r| r.path.clone())).flatten();
        let mut seen = HashSet::new();
        let unique: Vec<&SearchResult> = s.found.iter().filter(|r| seen.insert(r.path.as_str())).collect();
        let strong: Vec<&SearchResult> = unique.iter().copied().filter(|r| !r.weak).collect();
        let weak: Vec<&SearchResult> = unique.iter().copied().filter(|r| r.weak).collect();
        let note_line = if s.notes.is_empty() { String::new() } else { format!(" · {}", s.notes.join(" · ")) };

        if !ui.get_message().is_empty() && s.found.is_empty() {
            // an error message is showing
        } else if strong.is_empty() && !weak.is_empty() && !s.weak_open {
            let n = weak.len();
            ui.set_message(format!("No strong matches for “{}”{note_line}", s.query).into());
            ui.set_message_action(format!("Show {n} weaker match{}", if n == 1 { "" } else { "es" }).into());
        } else if strong.is_empty() && weak.is_empty() {
            ui.set_message(format!("No results for “{}”{note_line}", s.query).into());
            ui.set_message_action("".into());
        } else {
            ui.set_message("".into());
            ui.set_message_action("".into());
        }
        if !s.notes.is_empty() && !INDEXING.with(Cell::get) {
            ui.set_status(s.notes.join(" · ").into());
        }

        let mut sections: Vec<(&str, Vec<&SearchResult>)> = vec![];
        if let Some(first) = strong.first() {
            sections.push(("Top Hit", vec![*first]));
        }
        for name in GROUPS {
            let members: Vec<&SearchResult> = strong.iter().skip(1).copied().filter(|r| group(r) == name).collect();
            if !members.is_empty() {
                sections.push((name, members));
            }
        }
        if s.weak_open && !weak.is_empty() {
            sections.push(("Weaker matches", weak.clone()));
        }

        let (mut rows, mut shown, mut places, mut top) = (vec![], vec![], vec![], 0.0f32);
        for (name, members) in sections {
            let height = if top == 0.0 { HEADER_H - 6.0 } else { HEADER_H };
            rows.push(Row {
                header: true,
                title: name.to_uppercase().into(),
                item: -1,
                top,
                height,
                ..Row::default()
            });
            top += height;
            for result in members {
                let (label, tint) = badge(&result.file_type);
                rows.push(Row {
                    header: false,
                    title: result.filename.clone().into(),
                    subtitle: subtitle(result).into(),
                    right: folder_label(&result.folder).into(),
                    badge: label,
                    badge_color: tint,
                    weak: result.weak,
                    item: shown.len() as i32,
                    top,
                    height: ROW_H,
                    action: false,
                });
                places.push((top, top + ROW_H));
                shown.push((*result).clone());
                top += ROW_H;
            }
        }
        // Inline "Show N weaker matches" row at bottom even when >= 1 strong match exists!
        if !strong.is_empty() && !weak.is_empty() && !s.weak_open {
            let n = weak.len();
            rows.push(Row {
                header: false,
                action: true,
                title: format!("Show {n} weaker match{}", if n == 1 { "" } else { "es" }).into(),
                item: -1,
                top,
                height: ACTION_ROW_H,
                ..Row::default()
            });
            top += ACTION_ROW_H;
        }

        s.shown = shown;
        s.places = places;
        ui.set_rows(ModelRc::new(VecModel::from(rows)));
        ui.set_rows_height(top);
        let before = previous.as_deref();
        let keep = if fresh {
            0
        } else {
            before.and_then(|p| s.shown.iter().position(|r| r.path == p)).map(|i| i as i32).unwrap_or(0)
        };
        s.selected = -1;
        (!s.shown.is_empty()).then_some(keep)
    });
    if fresh {
        ui.invoke_scroll_top();
    }
    let has_query = STATE.with_borrow(|s| !s.query.trim().is_empty() || s.filter.kind == "clips");
    expand(ui, has_query);
    match select {
        Some(item) => choose(ui, item),
        None => {
            ui.set_selected(-1);
            ui.set_preview(Preview::default());
            STATE.with_borrow_mut(|s| s.pictured = None);
        }
    }
}

fn choose(ui: &Panel, item: i32) {
    let picked = STATE.with_borrow_mut(|s| {
        if item < 0 || item as usize >= s.shown.len() || item == s.selected {
            return None;
        }
        s.selected = item;
        s.excerpt_generation += 1;
        let result = s.shown[item as usize].clone();
        let picture = pictured(&result);
        let same = picture.is_some() && s.pictured == picture;
        if !same {
            s.pictured = None;
        }
        Some((result, s.places[item as usize], s.excerpt_generation, picture.is_some(), same))
    });
    let Some((result, (top, bottom), generation, media, same)) = picked else { return };
    ui.set_selected(item);
    ui.invoke_show_row(top, bottom);
    ui.invoke_reset_excerpt();
    let (label, tint) = badge(&result.file_type);
    let mem = is_memory(&result);
    let before = ui.get_preview();
    ui.set_preview(Preview {
        shown: true,
        title: result.filename.clone().into(),
        meta: meta(&result).into(),
        text: if mem {
            result.snippet.clone().into()
        } else if media && !same {
            SharedString::default()
        } else {
            before.text
        },
        badge: label,
        badge_color: tint,
        media: media && (!same || before.media),
        has_picture: same && before.has_picture,
        picture: if same { before.picture } else { slint::Image::default() },
        is_memory: mem,
        rich: if mem { rich::excerpt(&result.snippet, &ui.get_query(), ui.global::<Theme>().get_accent()) } else if media && !same { Default::default() } else { before.rich },
    });
    if mem {
        if media {
            ask_picture(ui);
        }
    } else {
        send(Job::Excerpt(generation, result.path.clone(), result.segment_id));
    }
}

fn show_excerpt(ui: &Panel, generation: u64, text: Result<Excerpt, String>) {
    let is_pictured = STATE.with_borrow(|s| {
        if s.excerpt_generation != generation {
            return None;
        }
        Some(s.shown.get(s.selected.max(0) as usize).and_then(pictured).is_some())
    });
    let Some(has_media_kind) = is_pictured else { return };
    let mut preview = ui.get_preview();
    let exists = STATE
        .with_borrow(|s| s.shown.get(s.selected.max(0) as usize).map(|r| Path::new(&r.path).exists()))
        .unwrap_or(false);
    preview.text = match text {
        Ok(excerpt) => {
            let mut body = excerpt.text.trim().to_string();
            if excerpt.truncated {
                body.push('…');
            }
            body.into()
        }
        Err(error) => error.into(),
    };
    preview.rich = rich::excerpt(&preview.text, &ui.get_query(), ui.global::<Theme>().get_accent());
    // Keep media preview enabled for skipped/pending images & videos as long as the file exists on disk!
    let want_picture = has_media_kind && exists;
    preview.media = want_picture;
    ui.set_preview(preview);
    if want_picture {
        ask_picture(ui);
    }
}

fn ask_picture(ui: &Panel) {
    let scale = ui.window().scale_factor();
    let pixels = |length: f32| (length * scale).floor().max(1.0) as usize;
    let (width, height) = (pixels(ui.get_picture_width()), pixels(ui.get_picture_height()));
    STATE.with_borrow_mut(|s| {
        let Some(wanted) = s.shown.get(s.selected.max(0) as usize).and_then(pictured) else { return };
        if s.pictured.as_ref() == Some(&wanted) {
            return;
        }
        s.pictured = Some(wanted.clone());
        if let Some(pictures) = &s.pictures {
            let _ = pictures.send(PictureJob { shown: wanted, width, height });
        }
    });
}

fn show_picture(ui: &Panel, shown: &Pictured, picture: Option<slint::SharedPixelBuffer<slint::Rgb8Pixel>>) {
    if STATE.with_borrow(|s| s.pictured.as_ref() != Some(shown)) {
        return;
    }
    let mut preview = ui.get_preview();
    preview.media = picture.is_some();
    preview.has_picture = picture.is_some();
    preview.picture = picture.map(slint::Image::from_rgb8).unwrap_or_default();
    ui.set_preview(preview);
}

fn edited(ui: &Panel, text: &str) {
    ui.set_star(false);
    if ui.get_asking() {
        return;
    }
    let (clean, wants_here) = parse_in_here(text);
    // typed over: an ordinary search again
    STATE.with_borrow_mut(|s| {
        if s.filter.similar.as_deref().is_some_and(|p| similar_query(p) != text) {
            s.filter.similar = None;
        }
    });
    let (generation, filter) = STATE.with_borrow_mut(|s| {
        s.generation += 1;
        if wants_here {
            if let Some(folder) = &s.fg_context.explorer_folder {
                s.filter.scope_folder = Some(folder.to_string_lossy().into_owned());
            }
        }
        (s.generation, s.filter.clone())
    });
    update_chips(ui);
    if clean.trim().is_empty() && filter.kind != "clips" {
        STATE.with_borrow_mut(|s| {
            s.query.clear();
            s.found.clear();
            s.notes.clear();
            s.shown.clear();
            s.places.clear();
            s.selected = -1;
            s.pictured = None;
            s.weak_open = false;
            s.excerpt_generation += 1;
        });
        ui.set_rows(ModelRc::new(VecModel::default()));
        ui.set_rows_height(0.0);
        ui.set_selected(-1);
        ui.set_preview(Preview::default());
        ui.set_message("".into());
        ui.set_message_action("".into());
        expand(ui, false);
        return;
    }
    send(Job::Search(generation, text.to_string(), filter));
}

fn look_again(ui: &Panel) {
    let query = ui.get_query();
    if !query.trim().is_empty() && !ui.get_in_settings() && !ui.get_in_setup() && STATE.with_borrow(|s| s.shown.is_empty()) {
        edited(ui, &query);
    }
}

// ------------------------------------------------------------------ the window

fn expand(ui: &Panel, tall: bool) {
    let gen = STATE.with_borrow_mut(|s| {
        s.expand_gen += 1;
        s.expand_gen
    });
    if tall {
        STATE.with_borrow_mut(|s| {
            if let Some(t) = &s.expand_timer {
                t.stop();
            }
        });
        ui.set_tall(true);
        ui.set_expanded(true);
    } else if ui.get_expanded() {
        ui.set_expanded(false);
        let delay = if ui.global::<Theme>().get_reduce_motion() {
            Duration::ZERO
        } else {
            Duration::from_millis(260)
        };
        let weak = ui.as_weak();
        STATE.with_borrow_mut(|s| {
            let timer = s.expand_timer.get_or_insert_with(Timer::default);
            timer.start(TimerMode::SingleShot, delay, move || {
                if STATE.with_borrow(|s| s.expand_gen) != gen {
                    return;
                }
                if let Some(ui) = weak.upgrade() {
                    if !ui.get_expanded() {
                        ui.set_tall(false);
                    }
                }
            });
        });
    }
}

fn hint(key: &str, symbol: bool, label: &str) -> Hint {
    Hint { key: key.into(), symbol, label: label.into() }
}

fn mode_hints(asking: bool) -> Vec<Hint> {
    if asking {
        vec![
            hint("↵", true, "Ask"),
            hint("⇥", true, "Search"),
            hint("Ctrl+N", false, "New chat"),
            hint("Ctrl+,", false, "Settings"),
            hint("Esc", false, "Close"),
        ]
    } else {
        vec![
            hint("↵", true, "Open"),
            hint("⇥", true, "Ask Juno"),
            hint("Ctrl+,", false, "Settings"),
            hint("Esc", false, "Close"),
        ]
    }
}

fn switch_mode(ui: &Panel, asking: bool) {
    if ui.get_asking() == asking {
        return;
    }
    ui.set_star(false);
    let typed = ui.get_query().to_string();
    let restore = ask::ASK
        .with_borrow_mut(|a| a.as_mut().map(|a| std::mem::replace(&mut a.other_text, typed)))
        .unwrap_or_default();
    // the folder searched in stays the folder asked about
    if let Some(folder) = STATE.with_borrow(|s| s.filter.scope_folder.clone()).filter(|_| asking) {
        ask::set_scope(ui, &folder);
    }
    ui.set_asking(asking);
    ui.set_query(restore.clone().into());
    ui.set_hints(ModelRc::new(VecModel::from(mode_hints(asking))));
    if asking {
        expand(ui, true);
    } else {
        edited(ui, &restore);
        if restore.trim().is_empty() && STATE.with_borrow(|s| s.filter.kind != "clips") {
            expand(ui, false);
        }
    }
    ui.invoke_focus_search();
}

fn with_window<T>(ui: &Panel, f: impl FnOnce(&winit::window::Window) -> T) -> Option<T> {
    ui.window().with_winit_window(f)
}

#[cfg(windows)]
fn hwnd_of(ui: &Panel) -> Option<isize> {
    with_window(ui, |w| {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match w.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => Some(handle.hwnd.get()),
            _ => None,
        }
    })
    .flatten()
}

/// Positions the panel clamped strictly inside `info.work` so it never clips behind the taskbar on High-DPI laptops.
fn place(ui: &Panel) {
    if let Some((left, top, width, height, scale)) = pointer_screen() {
        let win_w = ((PANEL_W + 2.0 * MARGIN) * scale) as i32;
        let win_h = ((FULL_H + 2.0 * MARGIN) * scale) as i32;
        let raw_x = left + (width - win_w) / 2;
        let raw_y = top + (height as f32 * 0.14 - MARGIN * scale) as i32;
        let max_x = (left + width - win_w).max(left);
        let max_y = (top + height - win_h).max(top);
        let x = raw_x.clamp(left, max_x);
        let y = raw_y.clamp(top, max_y);
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
    }
}

#[cfg(windows)]
fn pointer_screen() -> Option<(i32, i32, i32, i32, f32)> {
    #[repr(C)]
    #[derive(Default)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }
    #[repr(C)]
    #[derive(Default)]
    struct MonitorInfo {
        size: u32,
        monitor: Rect,
        work: Rect,
        flags: u32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Point {
        x: i32,
        y: i32,
    }
    #[link(name = "user32")]
    extern "system" {
        fn GetCursorPos(point: *mut Point) -> i32;
        fn MonitorFromPoint(point: Point, flags: u32) -> isize;
        fn GetMonitorInfoW(monitor: isize, info: *mut MonitorInfo) -> i32;
    }
    #[link(name = "shcore")]
    extern "system" {
        fn GetDpiForMonitor(monitor: isize, kind: u32, x: *mut u32, y: *mut u32) -> i32;
    }
    unsafe {
        let mut point = Point::default();
        GetCursorPos(&mut point);
        let monitor = MonitorFromPoint(point, 2);
        let mut info = MonitorInfo { size: std::mem::size_of::<MonitorInfo>() as u32, ..Default::default() };
        if monitor == 0 || GetMonitorInfoW(monitor, &mut info) == 0 {
            return None;
        }
        let (mut dpi, mut _y) = (96u32, 96u32);
        if GetDpiForMonitor(monitor, 0, &mut dpi, &mut _y) != 0 || dpi == 0 {
            dpi = 96;
        }
        let r = info.work;
        Some((r.left, r.top, r.right - r.left, r.bottom - r.top, dpi as f32 / 96.0))
    }
}

#[cfg(not(windows))]
fn pointer_screen() -> Option<(i32, i32, i32, i32, f32)> {
    None
}

fn show_panel(ui: &Panel) {
    // Capture foreground Explorer / file dialog context BEFORE Juno takes focus!
    let ctx = win_native::foreground_context();
    STATE.with_borrow_mut(|s| {
        s.open = true;
        s.hide_gen += 1;
        if let Some(t) = &s.hide_timer {
            t.stop();
        }
        s.fg_context = ctx;
        if s.fg_context.explorer_folder.is_none() {
            s.filter.scope_folder = None;
        }
    });
    update_chips(ui);
    place(ui);
    let _ = ui.show();
    #[cfg(windows)]
    if let Some(hwnd) = hwnd_of(ui) {
        win_native::force_foreground(hwnd);
    }
    with_window(ui, |w| w.focus_window());
    ui.set_appear(true);
    ui.invoke_focus_and_select_search();
    offer_star(ui);
}

fn place_taken(ui: &Panel) -> bool {
    let prefs = ui.global::<Prefs>();
    !prefs.get_update().is_empty() || (!prefs.get_engine_title().is_empty() && !prefs.get_engine_closed())
}

fn offer_star(ui: &Panel) {
    let Some(home) = STATE.with_borrow(|s| s.star_home.clone()) else { return };
    if !juno_core::star::due(&home) || place_taken(ui) {
        return;
    }
    let (weak, before) = (ui.as_weak(), ui.get_query());
    Timer::single_shot(Duration::from_millis(900), move || {
        let Some(ui) = weak.upgrade() else { return };
        let quiet = STATE.with_borrow(|s| s.open) && ui.get_query() == before && !ui.get_asking() && !ui.get_in_settings() && !ui.get_in_setup();
        if quiet && !ui.get_star() && !place_taken(&ui) && juno_core::star::due(&home) && juno_core::star::shown(&home) {
            ui.set_star(true);
        }
    });
}

fn count_use() {
    if let Some(home) = STATE.with_borrow(|s| s.star_home.clone()) {
        juno_core::star::used(&home);
    }
}

fn hide_panel(ui: &Panel) {
    if !STATE.with_borrow(|s| s.open) {
        return;
    }
    let gen = STATE.with_borrow_mut(|s| {
        s.open = false;
        s.hide_gen += 1;
        s.hide_gen
    });
    ui.set_appear(false);
    ui.set_star(false);
    let delay = if ui.global::<Theme>().get_reduce_motion() {
        Duration::ZERO
    } else {
        Duration::from_millis(130)
    };
    let weak = ui.as_weak();
    STATE.with_borrow_mut(|s| {
        let timer = s.hide_timer.get_or_insert_with(Timer::default);
        timer.start(TimerMode::SingleShot, delay, move || {
            if STATE.with_borrow(|s| s.hide_gen) != gen {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                if !STATE.with_borrow(|s| s.open) {
                    let _ = ui.hide();
                }
            }
        });
    });
}

fn toggle(ui: &Panel) {
    if STATE.with_borrow(|s| s.open) {
        hide_panel(ui);
    } else {
        show_panel(ui);
    }
}

fn selected_result(item: i32) -> Option<SearchResult> {
    STATE.with_borrow(|s| s.shown.get(usize::try_from(item).ok()?).cloned())
}

fn open_file(path: &str, loc: Option<&serde_json::Map<String, Value>>) -> Result<(), String> {
    opener::open_at(path, loc).map(|_| ())
}

fn reveal_file(path: &str) -> Result<(), String> {
    opener::reveal(path)
}

fn open_selected(ui: &Panel, item: i32) {
    let Some(res) = selected_result(item) else { return };
    if let Some(link) = res.path.strip_prefix(LINK) {
        match juno_core::opener::open_web(link) {
            Ok(()) => hide_panel(ui),
            Err(error) => ui.set_status(error.into()),
        }
        return;
    }
    if is_memory(&res) {
        if let Ok(()) = tools_ui::copy_text(&res.snippet) {
            ui.set_status("Copied memory entry to clipboard".into());
        }
        hide_panel(ui);
        return;
    }
    let dialog = STATE.with_borrow(|s| s.fg_context.file_dialog.clone());
    if let Some(ctx) = dialog {
        if let Err(err) = win_native::inject_file_dialog(ctx.hwnd, &res.path) {
            ui.set_status(format!("Couldn’t attach: {err}").into());
            return;
        }
        count_use();
        hide_panel(ui);
        return;
    }
    let loc = (!res.loc.is_empty()).then_some(&res.loc);
    match open_file(&res.path, loc) {
        Ok(()) => {
            count_use();
            hide_panel(ui);
        }
        Err(err) => {
            ui.set_message(err.into());
            ui.set_message_action("".into());
            ui.set_status("File could not be opened".into());
        }
    }
}

fn reveal_selected(ui: &Panel, item: i32) {
    let Some(res) = selected_result(item) else { return };
    if is_memory(&res) {
        return;
    }
    match reveal_file(&res.path) {
        Ok(()) => {
            count_use();
            hide_panel(ui);
        }
        Err(err) => {
            ui.set_message(err.into());
            ui.set_message_action("".into());
            ui.set_status("File could not be revealed".into());
        }
    }
}

fn copy_path_selected(ui: &Panel, item: i32) {
    let Some(res) = selected_result(item) else { return };
    if is_memory(&res) {
        return;
    }
    if tools_ui::copy_text(&res.path).is_ok() {
        ui.set_status("Copied path to clipboard".into());
    }
}

fn copy_excerpt_selected(ui: &Panel, item: i32) {
    let Some(res) = selected_result(item) else { return };
    let text = if is_memory(&res) {
        res.snippet
    } else {
        let shown = ui.get_preview().text.to_string();
        if shown.is_empty() { res.snippet } else { shown }
    };
    if !text.is_empty() && tools_ui::copy_text(&text).is_ok() {
        ui.set_status("Copied excerpt to clipboard".into());
    }
}

fn ask_about_selected(ui: &Panel, item: i32) {
    let Some(res) = selected_result(item) else { return };
    if is_memory(&res) {
        return;
    }
    ask::set_scope(ui, &res.path);
    switch_mode(ui, true);
}

fn drag_out_selected(ui: &Panel, item: i32) {
    let Some(res) = selected_result(item) else { return };
    if is_memory(&res) {
        return;
    }
    if let Err(err) = win_native::drag_files_out(&[res.path]) {
        ui.set_status(format!("Drag out failed: {err}").into());
    }
}

fn similar_selected(ui: &Panel, item: i32) {
    let Some(res) = selected_result(item) else { return };
    if !is_memory(&res) {
        find_similar(ui, &res.path);
    }
}

// ------------------------------------------------------------------ MCP activity footer notice

pub fn set_mcp_paused_menu(on: bool) {
    PAUSE_MENU_ITEM.with_borrow(|item| {
        if let Some(item) = item {
            item.set_checked(on);
        }
    });
}

pub fn set_memory_menu(on: bool) {
    MEMORY_MENU_ITEM.with_borrow(|item| {
        if let Some(item) = item {
            item.set_checked(on);
        }
    });
}

fn show_mcp_activity(ui: &Panel, text: &str) {
    let gen = STATE.with_borrow_mut(|s| {
        s.mcp_activity_gen += 1;
        s.mcp_activity_gen
    });
    ui.set_mcp_activity(format!("AI: {text}").into());
    let weak = ui.as_weak();
    STATE.with_borrow_mut(|s| {
        let timer = s.mcp_timer.get_or_insert_with(Timer::default);
        timer.start(TimerMode::SingleShot, Duration::from_secs(4), move || {
            if STATE.with_borrow(|s| s.mcp_activity_gen) != gen {
                return;
            }
            if let Some(ui) = weak.upgrade() {
                ui.set_mcp_activity("".into());
            }
        });
    });
}

// ------------------------------------------------------------------ shortcut and tray

fn hotkey_spelling(text: &str) -> String {
    text.split('+')
        .map(|part| {
            let part = part.trim();
            match part.to_lowercase().as_str() {
                "ctrl" | "control" => "control".to_string(),
                "alt" | "option" => "alt".to_string(),
                "shift" => "shift".to_string(),
                "win" | "meta" | "cmd" | "super" => "super".to_string(),
                _ if part.chars().count() == 1 && part.chars().all(|c| c.is_ascii_alphabetic()) => format!("Key{}", part.to_uppercase()),
                _ if part.chars().count() == 1 && part.chars().all(|c| c.is_ascii_digit()) => format!("Digit{part}"),
                _ => part.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn update_tray_tooltip(hotkey: &str) {
    ACTIVE_HOTKEY.with_borrow_mut(|h| *h = hotkey.to_string());
    TRAY_HANDLE.with_borrow(|tray| {
        if let Some(tray) = tray {
            let _ = tray.set_tooltip(Some(format!("Juno — {hotkey}")));
        }
    });
}

fn tray_icon_image() -> Option<tray_icon::Icon> {
    let image = image::load_from_memory(include_bytes!("../../../../juno/assets/juno.png")).ok()?;
    let small = image.resize(32, 32, image::imageops::FilterType::Lanczos3).to_rgba8();
    let (w, h) = small.dimensions();
    tray_icon::Icon::from_rgba(small.into_raw(), w, h).ok()
}

fn set_hotkey(text: &str) -> Result<(), String> {
    let key: global_hotkey::hotkey::HotKey = hotkey_spelling(text)
        .parse()
        .map_err(|_| format!("{text} can’t be a shortcut"))?;
    let res = HOTKEYS.with_borrow_mut(|(manager, current)| {
        let Some(manager) = manager else { return Err("Shortcuts are not available".to_string()) };
        if *current == Some(key) {
            return Ok(());
        }
        manager.register(key).map_err(|_| format!("{text} is in use by another app"))?;
        if let Some(old) = current.take() {
            let _ = manager.unregister(old);
        }
        *current = Some(key);
        Ok(())
    });
    if res.is_ok() {
        update_tray_tooltip(text);
    }
    res
}

fn register_hotkey_with_fallback(preferred: &str) -> (String, Option<String>) {
    match set_hotkey(preferred) {
        Ok(()) => (preferred.to_string(), None),
        Err(first_err) => {
            for candidate in HOTKEY_FALLBACKS {
                if candidate.eq_ignore_ascii_case(preferred) {
                    continue;
                }
                if set_hotkey(candidate).is_ok() {
                    let msg = format!("{first_err}. Using {candidate} instead.");
                    return (candidate.to_string(), Some(msg));
                }
            }
            (preferred.to_string(), Some(first_err))
        }
    }
}

// ------------------------------------------------------------------ snapshots

fn snapshots(ui: &Panel, folder: PathBuf) {
    std::fs::create_dir_all(&folder).ok();
    let steps: Vec<(&str, &str, &str)> = vec![
        ("dark", "1_empty", ""),
        ("dark", "2_results", "inv"),
        ("dark", "3_words", "invoice total due"),
        ("dark", "4_none", "bankers algorithm"),
        ("light", "1_empty", ""),
        ("light", "2_results", "inv"),
        ("light", "3_words", "invoice total due"),
        ("light", "4_none", "bankers algorithm"),
    ];
    const SETUP_STEPS: [&str; 3] = ["12_setup_folders", "13_setup_models", "14_setup_shortcut"];
    const PAGES: [&str; 8] = [
        "7_settings_general",
        "8_settings_folders",
        "9_settings_search",
        "10_settings_ask",
        "15_settings_tools",
        "11_settings_advanced",
        "16_settings_keys",
        "19_settings_indexing",
    ];
    let steps: Vec<(&str, &str, &str)> = steps
        .into_iter()
        .flat_map(|step| match step.1 {
            "4_none" => {
                let mut more = vec![
                    step,
                    (step.0, "17_star_results", "inv"),
                    (step.0, "18_star", ""),
                    (step.0, "5_ask", ""),
                    (step.0, "6_answer", ""),
                ];
                more.extend(PAGES.iter().map(|page| (step.0, *page, "")));
                more.extend(SETUP_STEPS.iter().map(|page| (step.0, *page, "")));
                more
            }
            _ => vec![step],
        })
        .collect();
    let steps_named: Vec<(String, String)> = steps.iter().map(|(t, n, _)| (t.to_string(), n.to_string())).collect();
    let at = Rc::new(Cell::new(0usize));
    let timer = Rc::new(Timer::default());
    let weak = ui.as_weak();
    let keep = timer.clone();
    let prepare = move |ui: &Panel, step: usize| {
        let (theme, name, query) = steps[step];
        ui.global::<Theme>().set_choice(theme.into());
        if let Some(step) = SETUP_STEPS.iter().position(|p| *p == name) {
            if step == 0 {
                setup_ui::start(ui);
            }
            setup_ui::show_step(ui, step);
            return;
        }
        setup_ui::put_away(ui);
        if let Some(page) = PAGES.iter().position(|p| *p == name) {
            show_settings(ui, true);
            ui.global::<Prefs>().set_to_keys(page == 6);
            settings_ui::show_indexing(
                ui,
                &if page == 7 {
                    indexing::Report::Working(indexing::Working {
                        label: "Reading files",
                        count: "120 of 300".into(),
                        fraction: Some(0.4),
                    })
                } else {
                    indexing::Report::Done(indexing::Outcome {
                        state: "Up to date · checked at 14:05".into(),
                        notice: None,
                    })
                },
            );
            ui.global::<Prefs>().set_page(match page {
                6 => 5,
                7 => 1,
                page => page as i32,
            });
            return;
        }
        show_settings(ui, false);
        switch_mode(ui, name.contains("ask") || name.contains("answer"));
        let live = std::env::var("JUNO_SNAPSHOT_ASK").ok().filter(|q| !q.is_empty());
        match (name, &live) {
            ("6_answer", Some(question)) if theme == "dark" => ask::submit(ui, question),
            ("6_answer", Some(_)) => ask::open_saved(ui),
            ("6_answer", None) => ask::demo(ui),
            ("5_ask", Some(_)) => ask::new_chat(ui),
            _ => ask::clear_demo(ui),
        }
        if !ui.get_asking() {
            ui.set_query(query.into());
            edited(ui, query);
            ui.set_star(name.contains("star"));
        }
    };
    prepare(ui, 0);
    timer.start(TimerMode::Repeated, Duration::from_millis(600), move || {
        let _ = &keep;
        let Some(ui) = weak.upgrade() else { return };
        let step = at.get();
        if ui.get_busy() {
            return;
        }
        if let Ok(shot) = ui.window().take_snapshot() {
            let (theme, name) = &steps_named[step];
            let (w, h) = (shot.width(), shot.height());
            let mut out = image::RgbaImage::new(w, h);
            for (pixel, source) in out.pixels_mut().zip(shot.as_slice()) {
                let a = source.a as u32;
                let over = |c: u8| ((c as u32 * a + 255 * (255 - a)) / 255) as u8;
                *pixel = image::Rgba([over(source.r), over(source.g), over(source.b), 255]);
            }
            let _ = out.save(folder.join(format!("rust_{theme}_{name}.png")));
        }
        if step + 1 >= steps_named.len() {
            let _ = slint::quit_event_loop();
            return;
        }
        at.set(step + 1);
        prepare(&ui, step + 1);
    });
    std::mem::forget(timer);
}

fn show_settings(ui: &Panel, open: bool) {
    if ui.get_in_settings() == open || (open && setup_ui::showing()) {
        return;
    }
    if open {
        ui.set_star(false);
        STATE.with_borrow_mut(|s| s.query = ui.get_query().to_string());
        ui.set_query("".into());
        ui.set_in_settings(true);
        settings_ui::shown(ui, true);
        expand(ui, true);
        ui.set_hints(ModelRc::new(VecModel::from(vec![hint("Esc", false, "Back")])));
    } else {
        ui.set_in_settings(false);
        settings_ui::shown(ui, false);
        let asking = ui.get_asking();
        ui.set_hints(ModelRc::new(VecModel::from(mode_hints(asking))));
        let typed = STATE.with_borrow(|s| s.query.clone());
        ui.set_query(typed.clone().into());
        if !asking {
            edited(ui, &typed);
            if typed.trim().is_empty() && STATE.with_borrow(|s| s.filter.kind != "clips") {
                expand(ui, false);
            }
        }
    }
    ui.invoke_focus_search();
}

fn refresh_status(_ui: &Panel) {
    send(Job::Refresh);
}

#[cfg(windows)]
const NOTICE_TURN: Duration = Duration::from_secs(7);

#[cfg(windows)]
fn give_notice(window: isize, kind: &str, title: String, text: String, clicked: updates::tray::Clicked) {
    thread_local! {
        static FREE: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    let kind = kind.to_string();
    let now = Instant::now();
    let at = FREE.get().map_or(now, |free| free.max(now));
    FREE.set(Some(at + NOTICE_TURN));
    Timer::single_shot(at - now, move || {
        if !updates::tray::notify_kind(window as _, &kind, &title, &text, clicked) {
            eprintln!("Windows did not show the notice: {title}");
        }
    });
}

fn show_update(ui: &Panel) {
    let release = updates::offered(&settings_ui::home());
    let version = release.map(|r| r.version).unwrap_or_default();
    ui.global::<Prefs>().set_update(version.as_str().into());
    UPDATE_MENU.with_borrow(|menu| {
        let Some(menu) = menu else { return };
        let id = tray_icon::menu::MenuId::new(GET_UPDATE);
        if let Some(old) = menu.items().iter().find(|i| i.id() == &id).and_then(|i| i.as_menuitem()) {
            let _ = menu.remove(old);
        }
        if !version.is_empty() {
            let item = tray_icon::menu::MenuItem::with_id(GET_UPDATE, format!("Get Juno {version}…"), true, None);
            let _ = menu.insert(&item, 0);
        }
    });
}

/// Takes ``flag`` and the paths after it out of the arguments.
fn parse_files(args: &mut Vec<String>, flag: &str) -> Vec<String> {
    let Some(at) = args.iter().position(|a| a == flag) else {
        return vec![];
    };
    args.remove(at);
    let mut files = vec![];
    while at < args.len() && !args[at].starts_with("--") {
        files.push(args.remove(at));
    }
    files
}

/// Explorer starts Juno once for every selected file. Paths that arrive within this time are one selection.
const SELECTION_WAIT: Duration = Duration::from_millis(450);

/// The files of a selection that is still arriving, and how many have come in all.
static SELECTION: Mutex<(Vec<String>, u64)> = Mutex::new((Vec::new(), 0));

/// Adds ``paths`` to the selection; once no more arrive, Ask Juno opens about all of them together.
fn ask_about_files(ui: slint::Weak<Panel>, paths: Vec<String>) {
    let turn = {
        let mut held = SELECTION.lock().unwrap_or_else(|e| e.into_inner());
        for path in paths {
            if !held.0.contains(&path) {
                held.0.push(path);
            }
        }
        held.1 += 1;
        held.1
    };
    let _ = std::thread::Builder::new().name("selection".into()).spawn(move || {
        std::thread::sleep(SELECTION_WAIT);
        let paths = {
            let mut held = SELECTION.lock().unwrap_or_else(|e| e.into_inner());
            if held.1 != turn {
                return; // more came: the last one opens the panel
            }
            std::mem::take(&mut held.0)
        };
        let _ = ui.upgrade_in_event_loop(move |ui| {
            show_panel(&ui);
            ask::set_scope(&ui, &paths.join("\n"));
            switch_mode(&ui, true);
        });
    });
}

/// What the search bar shows while it lists files like ``path``.
fn similar_query(path: &str) -> String {
    format!("{SIMILAR} {}", Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

/// Searches for files like ``path``.
fn find_similar(ui: &Panel, path: &str) {
    switch_mode(ui, false);
    STATE.with_borrow_mut(|s| s.filter = ActiveFilter { kind: "all".into(), recent_days: None, scope_folder: None, similar: Some(path.to_string()) });
    let query = similar_query(path);
    ui.set_query(query.as_str().into());
    edited(ui, &query);
}

fn main() {
    let started = Instant::now();
    win_native::set_app_user_model_id("Juno.Desktop");

    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut value = |flag: &str| {
        let at = args.iter().position(|a| a == flag)?;
        args.remove(at);
        (at < args.len()).then(|| args.remove(at))
    };
    let chosen = value("--home").map(PathBuf::from);
    if let Some(folder) = &chosen {
        unsafe { std::env::set_var("JUNO_HOME", folder) };
    }
    let home = chosen.unwrap_or_else(data_home);
    if std::env::args().any(|a| a == "--mcp") {
        let _ = juno_core::mcp::serve(&home);
        return;
    }
    let snapshot = value("--snapshot").map(PathBuf::from);
    let measure = value("--measure").map(PathBuf::from);
    let ask_files = parse_files(&mut args, "--ask-files");
    let similar = parse_files(&mut args, "--similar");
    let at_sign_in = args.iter().any(|a| a == juno_core::startup::FLAG);
    let hidden = at_sign_in || args.iter().any(|a| a == "--hidden");
    let headless_test = snapshot.is_some() || measure.is_some();

    // Single-instance mutex: delegate to the already-running instance via named pipe and exit immediately.
    let _instance_guard = if !headless_test {
        match win_native::acquire_single_instance(&home) {
            Some(guard) => Some(guard),
            None => {
                let payload = if !similar.is_empty() {
                    json!({ "juno_ipc": "similar", "path": similar[0] }).to_string()
                } else if !ask_files.is_empty() {
                    json!({ "juno_ipc": "ask-files", "paths": ask_files }).to_string()
                } else {
                    r#"{"juno_ipc":"show"}"#.to_string()
                };
                // the first one may still be starting, and opens its pipe a little later than it takes the lock
                for _ in 0..25 {
                    if win_native::try_send_ipc(&home, &payload, 3000).is_some() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                return;
            }
        }
    } else {
        None
    };

    let settings = Settings::load(&home);
    let reduce_motion = juno_core::settings::stored(&home)
        .get("reduce_motion")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let _ = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(|attributes| {
            #[cfg(windows)]
            let attributes = {
                use winit::platform::windows::WindowAttributesExtWindows;
                attributes.with_skip_taskbar(true)
            };
            attributes
        })
        .select();
    let ui = Panel::new().expect("the panel");
    ui.global::<Theme>().set_choice(settings.theme.clone().into());
    ui.global::<Theme>().set_reduce_motion(reduce_motion);
    ui.global::<Prefs>().set_reduce_motion(reduce_motion);
    ui.global::<Prefs>().set_hotkey(settings.hotkey.clone().into());
    STATE.with_borrow_mut(|s| s.home = home.clone());
    update_chips(&ui);

    // One shared quantized vector matrix across search worker, Ask Juno, AND the MCP named-pipe daemon!
    let shared_matrix = new_shared_matrix();
    let (jobs, inbox) = mpsc::channel();
    STATE.with_borrow_mut(|s| s.jobs = Some(jobs.clone()));
    let runtime = Runtime::new(&settings);
    settings_ui::prepare(&home, runtime.clone());
    let meaning = (!headless_test).then(|| {
        let (queries, waiting) = mpsc::channel();
        let (home, runtime) = (home.clone(), runtime.clone());
        std::thread::Builder::new()
            .name("meaning".into())
            .spawn(move || meaning_thread(home, runtime, waiting, jobs))
            .expect("meaning thread");
        queries
    });
    {
        let (home, shared, weak) = (home.clone(), shared_matrix.clone(), ui.as_weak());
        std::thread::Builder::new()
            .name("search".into())
            .spawn(move || worker(home, shared, inbox, meaning, weak))
            .expect("search thread");
    }
    {
        let (pictures, waiting) = mpsc::channel();
        STATE.with_borrow_mut(|s| s.pictures = Some(pictures));
        let (home, weak) = (home.clone(), ui.as_weak());
        std::thread::Builder::new()
            .name("pictures".into())
            .spawn(move || picture_thread(home, waiting, weak))
            .expect("picture thread");
    }

    if !headless_test {
        STATE.with_borrow_mut(|s| s.star_home = Some(home.clone()));
        // Shared Named-Pipe Daemon (show / ask-files / MCP JSON-RPC)
        let daemon = juno_core::mcp::Daemon::new(
            &home,
            shared_matrix.clone(),
            runtime.clone(),
            Arc::new(juno_core::mcp::message_box_ask),
            Some(Arc::new({
                let ui = ui.as_weak();
                move |msg: &str| {
                    let text = msg.to_string();
                    let _ = ui.upgrade_in_event_loop(move |ui| show_mcp_activity(&ui, &text));
                }
            })),
        );
        let weak_ipc = ui.as_weak();
        win_native::start_ipc_server(home.clone(), move |line| {
            let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                return r#"{"error":"invalid json"}"#.to_string();
            };
            if let Some(cmd) = msg.get("juno_ipc").and_then(Value::as_str) {
                match cmd {
                    "show" => {
                        let weak = weak_ipc.clone();
                        let _ = weak.upgrade_in_event_loop(|ui| show_panel(&ui));
                        return r#"{"ok":true}"#.to_string();
                    }
                    "ask-files" => {
                        let paths = msg["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect();
                        ask_about_files(weak_ipc.clone(), paths);
                        return r#"{"ok":true}"#.to_string();
                    }
                    "similar" => {
                        let path = msg["path"].as_str().unwrap_or("").to_string();
                        let _ = weak_ipc.clone().upgrade_in_event_loop(move |ui| {
                            show_panel(&ui);
                            find_similar(&ui, &path);
                        });
                        return r#"{"ok":true}"#.to_string();
                    }
                    juno_core::mcp::IPC_MCP => return daemon.handle(&msg),
                    _ => return r#"{"error":"unknown ipc command"}"#.to_string(),
                }
            }
            if msg.get("jsonrpc").and_then(Value::as_str) == Some("2.0") {
                return daemon.handle(&msg);
            }
            r#"{"error":"unrecognized request"}"#.to_string()
        });

        // Opt-in clipboard memory listener & startup expiration prune
        if settings.clip_memory {
            clip_memory::prune_expired(&home, settings.clip_expire_days);
        }
        let clip_home = home.clone();
        let clip_rt = runtime.clone();
        clip_memory::start_clipboard_listener(home.clone(), move |text, app| {
            let settings = Settings::load(&clip_home);
            if !settings.clip_memory {
                return;
            }
            let vec_opt = clip_memory::memory_vector(&settings, &clip_rt, &app, &text);
            let _ = clip_memory::record_text(&clip_home, &text, &app, settings.clip_expire_days, vec_opt.as_deref());
        });
    }

    let stop_watching = Arc::new(std::sync::atomic::AtomicBool::new(false));
    if !headless_test {
        clip_memory::start_screenshot_watcher(home.clone(), runtime.clone(), stop_watching.clone());
        clip_memory::start_personal_sync(home.clone(), runtime.clone(), stop_watching.clone());
    }

    ask::setup(&ui, &settings, runtime.clone(), shared_matrix);

    // Wire UI callbacks
    ui.on_switch_mode({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                switch_mode(&ui, !ui.get_asking());
            }
        }
    });
    ui.on_submit({
        let weak = ui.as_weak();
        move |question| {
            if let Some(ui) = weak.upgrade() {
                ask::submit(&ui, &question);
                ui.invoke_focus_search();
            }
        }
    });
    ui.on_stop(ask::stop);
    ui.on_new_chat({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ask::new_chat(&ui);
                ui.invoke_focus_search();
            }
        }
    });
    ui.on_toggle_history({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ask::toggle_history(&ui);
            }
        }
    });
    ui.on_open_chat({
        let weak = ui.as_weak();
        move |id| {
            if let Some(ui) = weak.upgrade() {
                ask::open_chat(&ui, &id);
                ui.invoke_focus_search();
            }
        }
    });
    ui.on_open_source(move |turn, source| {
        if let Some(path) = ask::source_path(turn, source) {
            let _ = open_file(&path, None);
            count_use();
        }
    });
    ui.on_open_citation(move |turn, link| {
        if let Some(path) = ask::cited_path(turn, &link) {
            let _ = open_file(&path, None);
            count_use();
        }
    });
    ui.on_toggle_model_picker({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ask::toggle_model_picker(&ui);
            }
        }
    });
    ui.on_pick_model({
        let weak = ui.as_weak();
        move |provider, model| {
            if let Some(ui) = weak.upgrade() {
                ask::pick_model(&ui, &provider, &model);
            }
        }
    });
    ui.on_consent_reply({
        let weak = ui.as_weak();
        move |allow| {
            if let Some(ui) = weak.upgrade() {
                ask::consent_reply(&ui, allow);
            }
        }
    });
    ui.on_clear_ask_scope({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                ask::clear_scope(&ui);
            }
        }
    });
    ui.on_copy_answer({
        let weak = ui.as_weak();
        move |turn| {
            if let Some(ui) = weak.upgrade() {
                ask::copy_answer(&ui, turn);
            }
        }
    });
    ui.on_chat_filter_edited({
        let weak = ui.as_weak();
        move |q| {
            if let Some(ui) = weak.upgrade() {
                ask::filter_chats(&ui, &q);
            }
        }
    });
    ui.on_rename_chat({
        let weak = ui.as_weak();
        move |id, title| {
            if let Some(ui) = weak.upgrade() {
                ask::rename_chat(&ui, &id, &title);
            }
        }
    });
    ui.on_delete_chat({
        let weak = ui.as_weak();
        move |id| {
            if let Some(ui) = weak.upgrade() {
                ask::delete_chat(&ui, &id);
            }
        }
    });
    ui.on_star_clicked({
        let (weak, home) = (ui.as_weak(), home.clone());
        move |yes| {
            let Some(ui) = weak.upgrade() else { return };
            juno_core::star::done(&home);
            ui.set_star(false);
            if yes {
                updates::open_url(juno_core::star::PAGE);
            }
            ui.invoke_focus_search();
        }
    });
    ui.on_edited({
        let weak = ui.as_weak();
        move |text| {
            if let Some(ui) = weak.upgrade() {
                edited(&ui, &text);
            }
        }
    });
    ui.on_move({
        let weak = ui.as_weak();
        move |step| {
            let Some(ui) = weak.upgrade() else { return };
            let (selected, count) = STATE.with_borrow(|s| (s.selected, s.shown.len() as i32));
            if count > 0 {
                choose(&ui, (selected + step).clamp(0, count - 1));
            }
        }
    });
    ui.on_jump({
        let weak = ui.as_weak();
        move |where_to| {
            let Some(ui) = weak.upgrade() else { return };
            let count = STATE.with_borrow(|s| s.shown.len() as i32);
            if count > 0 {
                choose(&ui, if where_to < 0 { count - 1 } else { 0 });
            }
        }
    });
    ui.on_select({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                choose(&ui, item);
                ui.invoke_focus_search();
            }
        }
    });
    ui.on_open({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                open_selected(&ui, item);
            }
        }
    });
    ui.on_reveal({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                reveal_selected(&ui, item);
            }
        }
    });
    ui.on_copy_path({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                copy_path_selected(&ui, item);
            }
        }
    });
    ui.on_copy_excerpt({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                copy_excerpt_selected(&ui, item);
            }
        }
    });
    ui.on_ask_about({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                ask_about_selected(&ui, item);
            }
        }
    });
    ui.on_similar({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                similar_selected(&ui, item);
            }
        }
    });
    ui.on_drag_out({
        let weak = ui.as_weak();
        move |item| {
            if let Some(ui) = weak.upgrade() {
                drag_out_selected(&ui, item);
            }
        }
    });
    ui.on_chip_clicked({
        let weak = ui.as_weak();
        move |id| {
            let Some(ui) = weak.upgrade() else { return };
            if id == "date" {
                STATE.with_borrow_mut(|s| {
                    s.filter.recent_days = if s.filter.recent_days.is_some() { None } else { Some(30) };
                });
            } else {
                STATE.with_borrow_mut(|s| {
                    s.filter.kind = id.to_string();
                });
            }
            update_chips(&ui);
            let q = ui.get_query();
            edited(&ui, &q);
        }
    });
    ui.on_toggle_date_filter({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            STATE.with_borrow_mut(|s| {
                s.filter.recent_days = if s.filter.recent_days.is_some() { None } else { Some(30) };
            });
            update_chips(&ui);
            let q = ui.get_query();
            edited(&ui, &q);
        }
    });
    ui.on_toggle_scope_folder({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            STATE.with_borrow_mut(|s| {
                if s.filter.scope_folder.is_some() {
                    s.filter.scope_folder = None;
                } else if let Some(folder) = &s.fg_context.explorer_folder {
                    s.filter.scope_folder = Some(folder.to_string_lossy().into_owned());
                }
            });
            update_chips(&ui);
            let q = ui.get_query();
            edited(&ui, &q);
        }
    });
    ui.on_message_clicked({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                STATE.with_borrow_mut(|s| s.weak_open = true);
                present(&ui, true);
            }
        }
    });
    ui.on_escape({
        let weak = ui.as_weak();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            if ui.get_model_picker_open() {
                ui.set_model_picker_open(false);
            } else if ui.get_history_open() {
                ui.set_history_open(false);
            } else if ui.get_in_settings() {
                show_settings(&ui, false);
            } else if !ui.get_in_setup() && !ui.get_query().is_empty() {
                ui.set_query("".into());
                edited(&ui, "");
            } else {
                hide_panel(&ui);
            }
        }
    });
    ui.on_toggle_settings({
        let weak = ui.as_weak();
        move || {
            if let Some(ui) = weak.upgrade() {
                show_settings(&ui, !ui.get_in_settings());
            }
        }
    });
    ui.window().on_winit_window_event({
        let weak = ui.as_weak();
        move |_, event| {
            if let winit::event::WindowEvent::Focused(false) = event {
                if let Some(ui) = weak.upgrade() {
                    if !ui.get_pinned() {
                        STATE.with_borrow_mut(|s| s.last_blur_hide = Some(Instant::now()));
                        hide_panel(&ui);
                    }
                }
            }
            EventResult::Propagate
        }
    });

    if let Some(folder) = snapshot {
        ui.set_pinned(true);
        show_panel(&ui);
        snapshots(&ui, folder);
        slint::run_event_loop_until_quit().expect("event loop");
        runtime.stop_all();
        return;
    }

    if let Some(file) = measure {
        ui.set_pinned(true);
        let first = Rc::new(Cell::new(None::<f64>));
        let seen = first.clone();
        let _ = ui.window().set_rendering_notifier(move |state, _| {
            if matches!(state, slint::RenderingState::AfterRendering) && seen.get().is_none() {
                seen.set(Some(started.elapsed().as_secs_f64() * 1000.0));
            }
        });
        show_panel(&ui);
        let looped = Rc::new(Cell::new(0.0f64));
        let mark = looped.clone();
        Timer::single_shot(Duration::ZERO, move || mark.set(started.elapsed().as_secs_f64() * 1000.0));
        let weak = ui.as_weak();
        Timer::single_shot(Duration::from_millis(1200), move || {
            if let Some(ui) = weak.upgrade() {
                ui.set_query("inv".into());
                edited(&ui, "inv");
            }
        });
        if std::env::var_os("JUNO_ANIMATE").is_some() {
            let weak = ui.as_weak();
            let flip = Timer::default();
            flip.start(TimerMode::Repeated, Duration::from_millis(300), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_tall(true);
                    ui.set_expanded(!ui.get_expanded());
                }
            });
            std::mem::forget(flip);
        }
        let weak = ui.as_weak();
        let file = file.clone();
        Timer::single_shot(Duration::from_millis(4000), move || {
            let mut frames = vec![];
            if let Some(ui) = weak.upgrade() {
                for _ in 0..20 {
                    let t = Instant::now();
                    let _ = ui.window().take_snapshot();
                    frames.push(t.elapsed().as_secs_f64() * 1000.0);
                }
            }
            frames.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let line = format!(
                "{{\"first_frame_ms\": {:.1}, \"first_loop_ms\": {:.1}, \"full_frame_ms\": {:.2}, \"pid\": {}}}\n",
                first.get().unwrap_or(-1.0),
                looped.get(),
                frames.get(frames.len() / 2).copied().unwrap_or(-1.0),
                std::process::id()
            );
            let _ = std::fs::write(&file, line);
            let _ = slint::quit_event_loop();
        });
        slint::run_event_loop_until_quit().expect("event loop");
        runtime.stop_all();
        return;
    }

    // Indexing & watcher
    let tray_win_slot = Arc::new(std::sync::atomic::AtomicIsize::new(0));
    let indexing = indexing::Indexing::new(settings.clone(), runtime.clone(), {
        let (weak, tray_win_slot) = (ui.as_weak(), tray_win_slot.clone());
        Box::new(move |report: indexing::Report| {
            let tray_win_slot = tray_win_slot.clone();
            let _ = weak.upgrade_in_event_loop(move |ui| {
                settings_ui::show_indexing(&ui, &report);
                match report {
                    indexing::Report::Working(working) => {
                        INDEXING.set(true);
                        ui.set_status(format!("● {}", format!("{} {}", working.label, working.count).trim_end()).into());
                    }
                    indexing::Report::Done(outcome) => {
                        INDEXING.set(false);
                        send(Job::Refresh);
                        look_again(&ui);
                        #[cfg(windows)]
                        {
                            let window = tray_win_slot.load(std::sync::atomic::Ordering::Relaxed);
                            if let (true, Some((title, text))) = (window != 0, outcome.notice) {
                                let weak = ui.as_weak();
                                let open = move || {
                                    let _ = weak.upgrade_in_event_loop(|ui| show_panel(&ui));
                                };
                                give_notice(window, "indexing", title, text, Arc::new(open));
                            }
                        }
                        #[cfg(not(windows))]
                        let _ = outcome;
                    }
                }
            });
        })
    });

    ui.on_rescan({
        let (weak, indexing) = (ui.as_weak(), indexing.clone());
        move || {
            indexing.rescan(false);
            if let Some(ui) = weak.upgrade() {
                ui.set_status("● Rescanning files…".into());
            }
        }
    });

    // Global hotkey with fallback chain
    HOTKEYS.with_borrow_mut(|h| h.0 = global_hotkey::GlobalHotKeyManager::new().ok());
    let (active_hk, hk_problem) = register_hotkey_with_fallback(&settings.hotkey);
    if let Some(problem) = &hk_problem {
        settings_ui::set_hotkey_problem(Some(problem.clone()));
        settings_ui::notice(&ui, problem, true);
    }
    global_hotkey::GlobalHotKeyEvent::set_event_handler(Some({
        let weak = ui.as_weak();
        move |event: global_hotkey::GlobalHotKeyEvent| {
            if event.state == global_hotkey::HotKeyState::Pressed {
                let _ = weak.upgrade_in_event_loop(|ui| {
                    if ui.global::<Prefs>().get_recording_hotkey() {
                        return;
                    }
                    if !(STATE.with_borrow(|s| s.open) && setup_ui::shortcut_pressed(&ui)) {
                        toggle(&ui);
                    }
                });
            }
        }
    }));

    // Tray icon & menu
    let menu = tray_icon::menu::Menu::new();
    let open_item = tray_icon::menu::MenuItem::new("Open Juno", true, None);
    let rescan_item = tray_icon::menu::MenuItem::new("Rescan files", true, None);
    let pause_ai_item = tray_icon::menu::CheckMenuItem::new("Pause AI access", true, settings.mcp_paused, None);
    let memory_item = tray_icon::menu::CheckMenuItem::new("Remember clipboard & screenshots", true, settings.clip_memory, None);
    let settings_item = tray_icon::menu::MenuItem::new("Settings", true, None);
    let quit_item = tray_icon::menu::MenuItem::new("Quit Juno", true, None);
    let _ = menu.append_items(&[&open_item, &rescan_item, &pause_ai_item, &memory_item, &settings_item, &quit_item]);
    let (open_id, rescan_id, pause_id, settings_id, quit_id) = (
        open_item.id().clone(),
        rescan_item.id().clone(),
        pause_ai_item.id().clone(),
        settings_item.id().clone(),
        quit_item.id().clone(),
    );
    PAUSE_MENU_ITEM.with_borrow_mut(|slot| *slot = Some(pause_ai_item.clone()));
    let memory_id = memory_item.id().clone();
    MEMORY_MENU_ITEM.with_borrow_mut(|slot| *slot = Some(memory_item.clone()));
    let mut tray = tray_icon::TrayIconBuilder::new()
        .with_tooltip(format!("Juno — {active_hk}"))
        .with_menu(Box::new(menu.clone()));
    if let Some(icon) = tray_icon_image() {
        tray = tray.with_icon(icon);
    }
    let tray_obj = tray.build().ok();
    #[cfg(windows)]
    let tray_window = tray_obj.as_ref().map(|t| t.window_handle() as isize);
    #[cfg(windows)]
    if let Some(w) = tray_window {
        tray_win_slot.store(w, std::sync::atomic::Ordering::Relaxed);
    }
    #[cfg(windows)]
    if let Some(window) = tray_window {
        updates::tray::listen(window as _);
        if let Some(problem) = &hk_problem {
            give_notice(
                window,
                "hotkey",
                "Juno shortcut changed".into(),
                problem.clone(),
                Arc::new(|| {}),
            );
        }
    }
    TRAY_HANDLE.with_borrow_mut(|slot| *slot = tray_obj);
    UPDATE_MENU.with_borrow_mut(|m| *m = Some(menu));
    show_update(&ui);

    // Update watcher
    {
        let weak = ui.as_weak();
        updates::watch(home.clone(), move |release| {
            let _ = weak.upgrade_in_event_loop(move |ui| {
                #[cfg_attr(not(windows), allow(unused_variables))]
                let (title, text) = updates::words(&release);
                #[cfg(windows)]
                if let Some(window) = tray_window {
                    give_notice(window, "update", title, text, Arc::new(updates::open_page));
                }
                show_update(&ui);
            });
        });
    }

    tray_icon::menu::MenuEvent::set_event_handler(Some(Arc::new({
        let (weak, indexing, home) = (ui.as_weak(), indexing.clone(), home.clone());
        move |event: tray_icon::menu::MenuEvent| {
            if event.id == quit_id {
                let _ = slint::invoke_from_event_loop(|| {
                    let _ = slint::quit_event_loop();
                });
            } else if event.id == tray_icon::menu::MenuId::new(GET_UPDATE) {
                updates::open_page();
            } else if event.id == rescan_id {
                indexing.rescan(false);
            } else if event.id == pause_id {
                let mut changes = serde_json::Map::new();
                let next = !Settings::load(&home).mcp_paused;
                changes.insert("mcp_paused".into(), json!(next));
                let _ = juno_core::settings::save_changes(&home, &changes);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    PAUSE_MENU_ITEM.with_borrow(|item| {
                        if let Some(item) = item {
                            item.set_checked(next);
                        }
                    });
                    ui.global::<Prefs>().set_mcp_paused(next);
                });
            } else if event.id == memory_id {
                let next = !Settings::load(&home).clip_memory;
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    settings_ui::set_bool(&ui, "clip_memory", next);
                });
            } else if event.id == settings_id {
                let _ = weak.upgrade_in_event_loop(|ui| {
                    show_panel(&ui);
                    show_settings(&ui, true);
                });
            } else if event.id == open_id {
                let _ = weak.upgrade_in_event_loop(|ui| show_panel(&ui));
            }
        }
    })));

    // Tray bounce fix: ignore left-click within 300 ms of a blur-hide.
    tray_icon::TrayIconEvent::set_event_handler(Some({
        let weak = ui.as_weak();
        move |event: tray_icon::TrayIconEvent| {
            if let tray_icon::TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            } = event
            {
                let _ = weak.upgrade_in_event_loop(|ui| {
                    let recently_blurred = STATE.with_borrow(|s| {
                        s.last_blur_hide.is_some_and(|t| t.elapsed() < Duration::from_millis(300))
                    });
                    if recently_blurred && !STATE.with_borrow(|s| s.open) {
                        return;
                    }
                    toggle(&ui);
                });
            }
        }
    }));

    // Engine blocked hook
    runtime.set_block_hook({
        let (weak, indexing) = (ui.as_weak(), indexing.clone());
        move |block| {
            if block.is_none() {
                indexing.start();
            }
            let _ = weak.upgrade_in_event_loop(move |ui| {
                let notice = engine::show(&ui, block);
                #[cfg(windows)]
                if let (Some(window), Some((title, text))) = (tray_window, notice) {
                    let weak = ui.as_weak();
                    let open = move || {
                        let _ = weak.upgrade_in_event_loop(|ui| {
                            show_panel(&ui);
                            engine::explain(&ui);
                        });
                    };
                    give_notice(window, "engine", title, text, Arc::new(open));
                }
            });
        }
    });

    // Folder watcher
    let watcher: Rc<RefCell<Option<juno_core::watcher::FolderWatcher>>> = Rc::default();
    let watch = {
        let (watcher, indexing, home) = (watcher.clone(), indexing.clone(), home.clone());
        move || {
            let settings = Settings::load(&home);
            let mut held = watcher.borrow_mut();
            if !settings.auto_index || settings.tracked_folders.is_empty() {
                *held = None;
                return;
            }
            let folders = held.get_or_insert_with(|| {
                let runs = indexing.clone();
                juno_core::watcher::FolderWatcher::new(juno_core::watcher::DEBOUNCE, &[settings.home.clone()], move || runs.start())
            });
            for problem in folders.set_roots(&settings.tracked_folders) {
                eprintln!("{problem}");
            }
        }
    };
    watch();

    settings_ui::install(
        &ui,
        settings_ui::Hooks {
            set_hotkey: Box::new(set_hotkey),
            folders_changed: Box::new({
                let indexing = indexing.clone();
                move || {
                    watch();
                    indexing.start();
                }
            }),
            models_changed: Box::new({
                let indexing = indexing.clone();
                move || indexing.start()
            }),
            rescan: Box::new({
                let indexing = indexing.clone();
                move |force| indexing.rescan(force)
            }),
            run_setup: Box::new({
                let weak = ui.as_weak();
                move || {
                    if let Some(ui) = weak.upgrade() {
                        setup_ui::start(&ui);
                    }
                }
            }),
        },
    );
    setup_ui::install(&ui);
    let first_run = setup_ui::start_if_needed(&ui);

    // Handle --ask-files on first instance launch
    if !similar.is_empty() {
        find_similar(&ui, &similar[0]);
    } else if !ask_files.is_empty() {
        ask_about_files(ui.as_weak(), ask_files.clone());
    }

    let catch_up = Timer::default();
    catch_up.start(
        TimerMode::SingleShot,
        if at_sign_in { juno_core::startup::TASK_DELAY } else { Duration::from_millis(700) },
        {
            let runs = indexing.clone();
            move || runs.catch_up()
        },
    );
    if !headless_test {
        let _ = std::thread::Builder::new().name("shortcuts".into()).spawn(move || {
            let _ = juno_core::startup::start_menu_refresh();
            if at_sign_in {
                let _ = juno_core::startup::refresh(None);
            }
        });
    }

    if !hidden || first_run || !ask_files.is_empty() || !similar.is_empty() {
        show_panel(&ui);
    }
    slint::run_event_loop_until_quit().expect("event loop");
    indexing.stop();
    stop_watching.store(true, std::sync::atomic::Ordering::Relaxed);
    watcher.borrow_mut().take();
    runtime.stop_all();
}
