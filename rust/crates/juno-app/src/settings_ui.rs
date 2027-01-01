//! Settings in the panel (SettingsView in juno/ui.py): fills the Prefs global from settings.json and cached
//! background probes, and saves each change at once through juno-core's settings::save_changes.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use juno_core::clip_memory;
use juno_core::index::canonical;
use juno_core::models::{self, State};
use juno_core::paths;
use juno_core::runtime::Runtime;
use juno_core::settings::{save_changes, stored};
use juno_core::win_native;
use juno_core::{Index, Settings};
use serde_json::{json, Map, Value};
use slint::{ComponentHandle, ModelRc, VecModel};

use crate::{FolderRow, ModelRow, Panel, Prefs, Theme};

const FILES: [(&str, &str, &str); 4] = [
    ("embed-text", "Search model", "EmbeddingGemma 2: search by meaning"),
    ("embed-pictures", "Picture search model", "EmbeddingGemma 2: find pictures by what they show"),
    (models::ENGINE, "Engine", "Runs the models on this PC"),
    ("answer", "Answer model", "gemma3:4b: answers on this PC"),
];
const MEANING_FILES: [&str; 2] = [models::ENGINE, "embed-text"];
const KEEP_LOADED: [i64; 9] = [5, 10, 15, 30, 60, 120, 240, 480, 1440];
const VIDEO_STEPS: [i64; 10] = [2, 5, 10, 15, 20, 30, 45, 60, 90, 120];
const CLIP_DAYS: [i64; 6] = [1, 7, 14, 30, 90, 365];
pub const DEFAULT_HOTKEY: &str = if cfg!(target_os = "macos") { "Alt+Space" } else { "Ctrl+Alt+L" };

struct Download {
    cancel: Arc<AtomicBool>,
    done: u64,
    total: u64,
}

#[derive(Default)]
struct Page {
    home: PathBuf,
    runtime: Option<Arc<Runtime>>,
    downloads: HashMap<String, Download>,
    removing: HashSet<String>,
    confirm: Option<String>,
    meaning_confirm: bool,
    hotkey_problem: Option<String>,
    shown: Option<Instant>,
    // Cached results from background probes (never computed on the UI thread).
    model_states: HashMap<String, Option<State>>,
    start_login: bool,
    folder_counts: HashMap<String, usize>,
    clip_counts: (usize, usize),
    probe_gen: u64,
}

thread_local! {
    static PAGE: RefCell<Page> = RefCell::default();
}

pub struct Hooks {
    pub set_hotkey: Box<dyn Fn(&str) -> Result<(), String>>,
    pub folders_changed: Box<dyn Fn()>,
    pub models_changed: Box<dyn Fn()>,
    pub rescan: Box<dyn Fn(bool)>,
    pub run_setup: Box<dyn Fn()>,
}

thread_local! {
    static HOOKS: RefCell<Option<Hooks>> = const { RefCell::new(None) };
}

pub fn home() -> PathBuf {
    PAGE.with_borrow(|p| p.home.clone())
}

pub fn folders_changed() {
    HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.folders_changed)()));
}

pub fn set_hotkey_problem(problem: Option<String>) {
    PAGE.with_borrow_mut(|p| p.hotkey_problem = problem);
}

fn mb(bytes: u64) -> String {
    models::mb(bytes)
}

pub fn notice(ui: &Panel, text: &str, bad: bool) {
    let prefs = ui.global::<Prefs>();
    prefs.set_notice(text.into());
    prefs.set_notice_bad(bad);
}

fn save(ui: &Panel, changes: Map<String, Value>) -> bool {
    match save_changes(&home(), &changes) {
        Ok(()) => true,
        Err(error) => {
            notice(ui, &format!("Couldn’t save settings: {error}"), true);
            false
        }
    }
}

fn save_one(ui: &Panel, key: &str, value: Value) -> bool {
    let mut changes = Map::new();
    changes.insert(key.into(), value);
    save(ui, changes)
}

pub fn prepare(home: &Path, runtime: Arc<Runtime>) {
    PAGE.with_borrow_mut(|p| {
        p.home = home.to_path_buf();
        p.runtime = Some(runtime);
    });
}

pub fn runtime() -> Option<Arc<Runtime>> {
    PAGE.with_borrow(|p| p.runtime.clone())
}

pub fn install(ui: &Panel, hooks: Hooks) {
    HOOKS.with_borrow_mut(|h| *h = Some(hooks));
    crate::tools_ui::install(ui);
    let prefs = ui.global::<Prefs>();
    let weak = ui.as_weak();
    prefs.on_set_bool({
        let weak = weak.clone();
        move |key, on| {
            if let Some(ui) = weak.upgrade() {
                set_bool(&ui, &key, on);
            }
        }
    });
    prefs.on_choose({
        let weak = weak.clone();
        move |key, i| {
            if let Some(ui) = weak.upgrade() {
                choose(&ui, &key, i);
            }
        }
    });
    prefs.on_step({
        let weak = weak.clone();
        move |key, d| {
            if let Some(ui) = weak.upgrade() {
                step(&ui, &key, d);
            }
        }
    });
    prefs.on_action({
        let weak = weak.clone();
        move |what| {
            if let Some(ui) = weak.upgrade() {
                action(&ui, &what);
            }
        }
    });
    prefs.on_hotkey_pressed({
        let weak = weak.clone();
        move |key, ctrl, alt, shift, win| {
            if let Some(ui) = weak.upgrade() {
                match spelling(&key, ctrl, alt, shift, win) {
                    Ok(text) => change_hotkey(&ui, &text),
                    Err(problem) => {
                        PAGE.with_borrow_mut(|p| p.hotkey_problem = Some(problem));
                        fill(&ui);
                    }
                }
            }
        }
    });
}

/// Refreshes heavy probes (model files, start-at-login shortcut, folder counts, clip counts) off the UI thread.
pub fn refresh_async(ui: &Panel) {
    let gen = PAGE.with_borrow_mut(|p| {
        p.probe_gen += 1;
        p.probe_gen
    });
    let home = home();
    let weak = ui.as_weak();
    let _ = std::thread::Builder::new().name("settings probe".into()).spawn(move || {
        let states: HashMap<String, Option<State>> = FILES
            .iter()
            .map(|(key, ..)| (key.to_string(), models::state(&home, key)))
            .collect();
        let start_login = juno_core::startup::enabled(None);
        let settings = Settings::load(&home);
        let folder_counts: HashMap<String, usize> = Index::open(&settings)
            .ok()
            .map(|idx| {
                idx.folder_file_counts()
                    .into_iter()
                    .map(|(root, n)| (canonical(&root), n))
                    .collect()
            })
            .unwrap_or_default();
        let clip_counts = clip_memory::count(&home);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let fresh = PAGE.with_borrow_mut(|p| {
                if p.probe_gen != gen {
                    return false;
                }
                p.model_states = states;
                p.start_login = start_login;
                p.folder_counts = folder_counts;
                p.clip_counts = clip_counts;
                true
            });
            if fresh {
                fill(&ui);
            }
        });
    });
}

/// Fills every page from settings.json and cached probe state (fast, UI-thread-safe).
pub fn fill(ui: &Panel) {
    let home = home();
    let s = stored(&home);
    let flag = |key: &str| s.get(key).and_then(Value::as_bool).unwrap_or(false);
    let text = |key: &str| s.get(key).and_then(Value::as_str).unwrap_or("").to_string();
    let number = |key: &str, default: i64| s.get(key).and_then(Value::as_f64).map(|f| f as i64).unwrap_or(default);
    let prefs = ui.global::<Prefs>();

    prefs.set_theme_index(match text("theme").as_str() {
        "dark" => 1,
        "light" => 2,
        _ => 0,
    });
    let reduce_motion = flag("reduce_motion");
    prefs.set_reduce_motion(reduce_motion);
    ui.global::<Theme>().set_reduce_motion(reduce_motion);

    let (start_login, states, folder_counts, clip_counts, hotkey_problem) = PAGE.with_borrow(|p| {
        (
            p.start_login,
            p.model_states.clone(),
            p.folder_counts.clone(),
            p.clip_counts,
            p.hotkey_problem.clone(),
        )
    });
    prefs.set_start_login(start_login);
    let hotkey = Some(text("hotkey")).filter(|h| !h.is_empty()).unwrap_or_else(|| DEFAULT_HOTKEY.into());
    prefs.set_hotkey(hotkey.into());
    prefs.set_hotkey_note(
        hotkey_problem
            .unwrap_or_else(|| "Shows and hides Juno from anywhere. Click the box and press a combination".into())
            .into(),
    );
    prefs.set_check_updates(flag("check_updates"));
    prefs.set_version(format!("Juno {}", juno_core::updates::current()).into());

    let folders: Vec<FolderRow> = s
        .get("tracked_folders")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(|path| {
                    let name = Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
                    let key = canonical(path);
                    let since = s
                        .get("folder_since")
                        .and_then(Value::as_object)
                        .is_some_and(|m| m.keys().any(|k| canonical(k) == key));
                    let count = folder_counts
                        .get(&key)
                        .map(|n| format!("{n} file{}", if *n == 1 { "" } else { "s" }))
                        .unwrap_or_default();
                    FolderRow {
                        name: name.into(),
                        path: path.into(),
                        count: count.into(),
                        mode: if since { "Only new files" } else { "Everything" }.into(),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    prefs.set_folders(ModelRc::new(VecModel::from(folders)));
    prefs.set_auto_index(flag("auto_index"));
    prefs.set_index_on_battery(flag("index_on_battery"));
    prefs.set_index_notifications(flag("index_notifications"));

    prefs.set_embed_enabled(flag("embed_enabled"));
    show_meaning(ui, &states);
    prefs.set_ocr_enabled(flag("ocr_enabled"));
    prefs.set_native_ocr(flag("native_ocr"));
    prefs.set_ocr_on_gpu(text("ocr_device") == "gpu");
    prefs.set_picture_search(flag("picture_search"));
    let pictures = states.get("embed-pictures").cloned().flatten();
    prefs.set_picture_caption(
        if !flag("embed_enabled") {
            "Turn on search by meaning first".to_string()
        } else if pictures.as_ref().is_some_and(|p| p.r#where == "missing") {
            format!("Needs the picture search model ({}) · Advanced → Model files", mb(pictures.map(|p| p.size).unwrap_or(0)))
        } else {
            "Find a photo by describing it, like “dog on a beach”".to_string()
        }
        .into(),
    );
    prefs.set_code_search(flag("code_search"));

    let model = text("model");
    prefs.set_answer_model(
        if model.is_empty() {
            "None chosen yet: choose one with the model button in Ask Juno".to_string()
        } else {
            format!("{model} · {}", text("provider"))
        }
        .into(),
    );
    prefs.set_beyond(flag("answer_beyond_files"));
    prefs.set_save_chats(flag("save_chat_history"));
    prefs.set_chats_place(Settings::load(&home).chats_dir().display().to_string().into());

    prefs.set_mcp_paused(flag("mcp_paused"));
    prefs.set_clip_memory(flag("clip_memory"));
    prefs.set_personal_sources(flag("personal_sources"));
    let expire_days = number("clip_expire_days", 30).max(1);
    prefs.set_clip_expire_label(format!("{expire_days} day{}", if expire_days == 1 { "" } else { "s" }).into());
    prefs.set_clip_counts(
        format!(
            "{} clip{} · {} screenshot{}",
            clip_counts.0,
            if clip_counts.0 == 1 { "" } else { "s" },
            clip_counts.1,
            if clip_counts.1 == 1 { "" } else { "s" }
        )
        .into(),
    );
    prefs.set_game_auto_pause(flag("game_auto_pause"));
    prefs.set_eco_qos(flag("eco_qos"));
    prefs.set_context_menu(flag("context_menu") || win_native::context_menu_enabled());

    prefs.set_device_index(if text("device") == "cpu" { 1 } else { 0 });
    prefs.set_embed_device_index(if text("embed_device") == "cpu" { 1 } else { 0 });
    prefs.set_search_on_gpu(flag("search_on_gpu"));
    prefs.set_keep_label(duration_text(number("keep_alive_minutes", 5)).into());
    prefs.set_video_label(format!("{} s", number("video_interval", 10)).into());
    let rows: Vec<ModelRow> = FILES
        .iter()
        .map(|(key, title, caption)| model_row(key, title, caption, states.get(*key).cloned().flatten()))
        .collect();
    prefs.set_models(ModelRc::new(VecModel::from(rows)));
    prefs.set_settings_path(format!("Settings in {}", home.join("settings.json").display()).into());
    crate::tools_ui::fill(ui);
}

/// Lightweight update for download progress ticks (200 ms): updates ONLY model rows & meaning caption without
/// touching tray menu or unrelated settings.
pub fn update_download_rows(ui: &Panel) {
    let states = PAGE.with_borrow(|p| p.model_states.clone());
    show_meaning(ui, &states);
    let rows: Vec<ModelRow> = FILES
        .iter()
        .map(|(key, title, caption)| model_row(key, title, caption, states.get(*key).cloned().flatten()))
        .collect();
    ui.global::<Prefs>().set_models(ModelRc::new(VecModel::from(rows)));
}

pub fn show_indexing(ui: &Panel, report: &crate::indexing::Report) {
    use crate::indexing::Report;
    let prefs = ui.global::<Prefs>();
    match report {
        Report::Working(working) => {
            prefs.set_indexing(true);
            prefs.set_index_label(working.label.into());
            prefs.set_index_count(working.count.as_str().into());
            prefs.set_index_fraction(working.fraction.unwrap_or(-1.0));
        }
        Report::Done(outcome) => {
            prefs.set_indexing(false);
            prefs.set_index_label(outcome.state.as_str().into());
            prefs.set_index_count("".into());
            prefs.set_index_fraction(1.0);
        }
    }
}

fn duration_text(minutes: i64) -> String {
    if minutes < 60 || minutes % 60 != 0 {
        return format!("{minutes} minutes");
    }
    let hours = minutes / 60;
    format!("{hours} hour{}", if hours == 1 { "" } else { "s" })
}

fn show_meaning(ui: &Panel, states: &HashMap<String, Option<State>>) {
    let prefs = ui.global::<Prefs>();
    let (running, done, total, confirm) = PAGE.with_borrow(|p| {
        let running: Vec<&Download> = MEANING_FILES.iter().filter_map(|k| p.downloads.get(*k)).collect();
        (
            !running.is_empty(),
            running.iter().map(|d| d.done).sum::<u64>(),
            running.iter().map(|d| d.total).sum::<u64>(),
            p.meaning_confirm,
        )
    });
    prefs.set_meaning_confirm("".into());
    if running {
        prefs.set_meaning_caption(format!("Downloading the search model… {} of {}", mb(done), mb(total)).into());
        prefs.set_meaning_button("Cancel".into());
        return;
    }
    let missing: Vec<State> = MEANING_FILES
        .iter()
        .filter_map(|k| states.get(*k).cloned().flatten())
        .filter(|s| s.r#where == "missing")
        .collect();
    if missing.is_empty() {
        if states.is_empty() {
            prefs.set_meaning_caption("Finds files by what they are about".into());
            prefs.set_meaning_button("".into());
            return;
        }
        let blocked = runtime().is_some_and(|r| r.blocked().is_some());
        prefs.set_meaning_caption(
            if blocked {
                "Finds files by what they are about · blocked by Windows"
            } else {
                "Finds files by what they are about · ready on this PC"
            }
            .into(),
        );
        prefs.set_meaning_button("".into());
        return;
    }
    let left: u64 = missing.iter().map(|s| s.size.saturating_sub(s.part)).sum();
    let offered = missing.iter().all(|s| s.downloadable);
    prefs.set_meaning_caption(
        if offered {
            format!("Needs the search model ({}, once) · not downloaded yet", mb(left))
        } else {
            "Needs the search model, which this copy of Juno cannot download".to_string()
        }
        .into(),
    );
    prefs.set_meaning_button(if offered { "Download…" } else { "" }.into());
    if offered && confirm {
        prefs.set_meaning_confirm(
            format!(
                "Download what search by meaning needs: {}, once. Free space on this drive: {:.1} GB. It comes from github.com and is checked against its SHA-256 before Juno uses it.",
                mb(left),
                models::free_bytes(&home()) as f64 / 1e9
            )
            .into(),
        );
    }
}

fn model_row(key: &str, title: &str, caption: &str, state: Option<State>) -> ModelRow {
    let (download, removing, confirm) = PAGE.with_borrow(|p| {
        (
            p.downloads.get(key).map(|d| (d.done, d.total)),
            p.removing.contains(key),
            p.confirm.as_deref() == Some(key),
        )
    });
    let mut row = ModelRow { key: key.into(), title: title.into(), caption: caption.into(), ..ModelRow::default() };
    if removing {
        row.status = "Removing…".into();
        row.busy = true;
        return row;
    }
    if let Some((done, total)) = download {
        row.status = format!("Downloading… {} of {}", mb(done), mb(total)).into();
        row.button = "Cancel".into();
        row.busy = true;
        row.progress = if total > 0 { done as f32 / total as f32 } else { 0.0 };
        return row;
    }
    let Some(state) = state else {
        row.status = "Checking…".into();
        return row;
    };
    let size = mb(state.size);
    match state.r#where.as_str() {
        "juno" => {
            row.status = format!("Juno’s copy · {size}").into();
            row.button = "Remove…".into();
            if confirm {
                row.confirm = format!(
                    "Delete Juno’s copy of {} ({size}) from this PC? What needs it stops until you download it again.",
                    state.label
                )
                .into();
                row.confirm_label = "Remove".into();
            }
        }
        "ollama" => row.status = format!("Using Ollama’s copy · {size}").into(),
        "external" => {
            row.status = if key == models::ENGINE {
                "Using a copy set up outside Juno".to_string()
            } else {
                format!("Using a copy set up outside Juno · {size}")
            }
            .into()
        }
        "included" => row.status = "Came with Juno".into(),
        _ if !state.downloadable => row.status = "Not downloaded · no download offered".into(),
        _ => {
            let part = if state.part > 0 { format!(" · {} so far", mb(state.part)) } else { String::new() };
            row.status = format!("Not downloaded · {size}{part}").into();
            row.button = "Download…".into();
            if confirm {
                let so_far = if state.part > 0 { format!(" ({} already downloaded)", mb(state.part)) } else { String::new() };
                row.confirm = format!(
                    "Download {}: {size}{so_far}, {} to go. Free space on this drive: {:.1} GB. It comes from github.com and is checked against its SHA-256 before Juno uses it.",
                    state.label,
                    mb(state.size.saturating_sub(state.part)),
                    models::free_bytes(&home()) as f64 / 1e9
                )
                .into();
                row.confirm_label = "Download".into();
            }
        }
    }
    row
}

pub fn set_bool(ui: &Panel, key: &str, on: bool) {
    let home = home();
    if key == "start-login" {
        save_one(ui, "start_with_windows_configured", json!(true));
        let weak = ui.as_weak();
        let _ = std::thread::Builder::new().name("sign-in shortcut".into()).spawn(move || {
            let result = if on { juno_core::startup::enable(None).map(|_| ()) } else { juno_core::startup::disable(None) };
            let _ = weak.upgrade_in_event_loop(move |ui| {
                if result.is_ok() {
                    PAGE.with_borrow_mut(|p| p.start_login = on);
                }
                match result {
                    Ok(()) => notice(&ui, if on { "Juno starts when you sign in" } else { "Juno no longer starts when you sign in" }, false),
                    Err(error) => notice(&ui, &format!("Couldn’t change starting at sign-in: {error}"), true),
                }
                fill(&ui);
            });
        });
        return;
    }
    if key == "ocr_device" {
        save_one(ui, "ocr_device", json!(if on { "gpu" } else { "cpu" })); // used from the next picture on
        fill(ui);
        return;
    }
    if key == "context_menu" {
        match std::env::current_exe().map_err(|e| e.to_string()).and_then(|exe| win_native::set_context_menu(&exe, on)) {
            Ok(()) => {
                save_one(ui, "context_menu", json!(on));
                notice(
                    ui,
                    if on {
                        "Added “Ask Juno about this” to Explorer’s context menu"
                    } else {
                        "Removed “Ask Juno about this” from Explorer’s context menu"
                    },
                    false,
                );
            }
            Err(err) => notice(ui, &format!("Couldn’t update context menu: {err}"), true),
        }
        fill(ui);
        return;
    }
    if save_one(ui, key, json!(on)) {
        match key {
            "auto_index" => {
                notice(ui, "", false);
                HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.folders_changed)()));
            }
            "embed_enabled" | "ocr_enabled" | "picture_search" | "code_search" | "index_on_battery" | "native_ocr" => {
                notice(ui, "", false);
                HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.models_changed)()));
            }
            "check_updates" => {
                notice(ui, "", false);
                crate::show_update(ui);
            }
            "search_on_gpu" => {
                if let Some(rt) = runtime() {
                    rt.update_settings(&Settings::load(&home));
                }
                notice(ui, "Updated search device; takes effect on the next search", false);
            }
            "clip_memory" => {
                crate::set_memory_menu(on);
                if on {
                    let expire = Settings::load(&home).clip_expire_days;
                    clip_memory::prune_expired(&home, expire);
                    notice(ui, "Clipboard memory enabled (secrets & password managers excluded)", false);
                } else {
                    notice(ui, "Clipboard memory paused", false);
                }
                refresh_async(ui);
            }
            "mcp_paused" => {
                crate::set_mcp_paused_menu(on);
                notice(ui, if on { "AI tool access paused" } else { "AI tool access resumed" }, false);
            }
            _ => notice(ui, "", false),
        }
    }
    fill(ui);
}

fn choose(ui: &Panel, key: &str, i: i32) {
    match key {
        "theme" => {
            let value = ["system", "dark", "light"][i.clamp(0, 2) as usize];
            ui.global::<Theme>().set_choice(value.into());
            save_one(ui, "theme", json!(value));
        }
        "device" | "embed_device" => {
            if save_one(ui, key, json!(if i == 1 { "cpu" } else { "auto" })) {
                if let Some(rt) = runtime() {
                    rt.update_settings(&Settings::load(&home()));
                }
                notice(ui, "Device setting saved; restart running models or Juno to apply immediately", false);
            }
        }
        _ => {}
    }
    fill(ui);
}

fn next_step(steps: &[i64], current: i64, d: i32) -> i64 {
    if d > 0 {
        steps.iter().copied().find(|v| *v > current).unwrap_or(*steps.last().unwrap())
    } else {
        steps.iter().rev().copied().find(|v| *v < current).unwrap_or(steps[0])
    }
}

fn step(ui: &Panel, key: &str, d: i32) {
    let home = home();
    let s = stored(&home);
    let number = |key: &str, default: i64| s.get(key).and_then(Value::as_f64).map(|f| f as i64).unwrap_or(default);
    match key {
        "keep" => {
            if save_one(ui, "keep_alive_minutes", json!(next_step(&KEEP_LOADED, number("keep_alive_minutes", 5), d))) {
                if let Some(rt) = runtime() {
                    rt.update_settings(&Settings::load(&home));
                }
                notice(ui, "Keep-alive updated for active models", false);
            }
        }
        "video" => {
            if save_one(ui, "video_interval", json!(next_step(&VIDEO_STEPS, number("video_interval", 10), d))) {
                notice(ui, "Video interval saved; scanning for updates", false);
                HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.models_changed)()));
            }
        }
        "clip-expire" => {
            let next = next_step(&CLIP_DAYS, number("clip_expire_days", 30), d);
            if save_one(ui, "clip_expire_days", json!(next)) {
                clip_memory::prune_expired(&home, next.max(1) as u64);
                refresh_async(ui);
            }
        }
        _ => {}
    }
    fill(ui);
}

/// 'Ctrl+Alt+K' from a key and its modifiers, or why it cannot be the shortcut.
pub fn spelling(key: &str, ctrl: bool, alt: bool, shift: bool, win: bool) -> Result<String, String> {
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return Err("Use a letter, a number, Space or F1–F12 with Ctrl, Alt or Win".into());
    };
    let name = match c {
        '\u{f704}'..='\u{f70f}' => format!("F{}", c as u32 - 0xf704 + 1),
        ' ' => "Space".into(),
        '!' => "1".into(),
        '@' => "2".into(),
        '#' => "3".into(),
        '$' => "4".into(),
        '%' => "5".into(),
        '^' => "6".into(),
        '&' => "7".into(),
        '*' => "8".into(),
        '(' => "9".into(),
        ')' => "0".into(),
        // Reject Backspace (\u{0008}), Tab (\u{0009}), Enter (\u{000a}/\u{000d}), Escape (\u{001b}) explicitly.
        '\u{0008}' | '\u{0009}' | '\u{000a}' | '\u{000d}' | '\u{001b}' => {
            return Err("Use a letter, a number, Space or F1–F12 with Ctrl, Alt or Win".into());
        }
        c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase().to_string(),
        c if (c as u32) >= 1 && (c as u32) <= 26 => char::from(b'A' + (c as u8) - 1).to_string(),
        _ => return Err("Use a letter, a number, Space or F1–F12 with Ctrl, Alt or Win".into()),
    };
    let function = name.starts_with('F') && name.len() > 1;
    if !(ctrl || alt || win) && !function {
        return Err(format!("{name} alone would get in the way of typing: add Ctrl, Alt or Win"));
    }
    let mut parts = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    let mut text = parts.join("+");
    if !text.is_empty() {
        text.push('+');
    }
    text.push_str(&name);
    Ok(text)
}

fn change_hotkey(ui: &Panel, text: &str) {
    let result = HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.set_hotkey)(text))).unwrap_or(Ok(()));
    match result {
        Ok(()) => {
            save_one(ui, "hotkey", json!(text));
            PAGE.with_borrow_mut(|p| p.hotkey_problem = None);
            notice(ui, &format!("The shortcut is now {text}"), false);
        }
        Err(problem) => {
            PAGE.with_borrow_mut(|p| p.hotkey_problem = Some(problem.clone()));
            notice(ui, &problem, true);
        }
    }
    fill(ui);
    crate::setup_ui::hotkey_changed(ui);
}

fn tracked(home: &Path) -> Vec<String> {
    stored(home)
        .get("tracked_folders")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default()
}

/// Adds ``folder`` to the tracked folders; checks forbidden system/root paths and chat-history overlap.
pub fn track(home: &Path, folder: &Path, since: Option<f64>) -> Result<(), String> {
    if let Some(reason) = paths::forbidden_reason(folder, Some(home)) {
        return Err(reason);
    }
    let chats_dir = Settings::load(home).chats_dir();
    if let Some(reason) = paths::chats_overlap_reason(folder, &chats_dir) {
        return Err(reason);
    }
    let path = folder.to_string_lossy().to_string();
    let key = canonical(&path);
    let folders = tracked(home);
    let name = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.to_string());
    for other in &folders {
        let other_key = canonical(other);
        if other_key == key {
            return Err(format!("Juno already tracks {}", name(other)));
        }
        if paths::is_within(Path::new(other), folder) {
            return Err(format!("{} is inside {}, which Juno already tracks", name(&path), name(other)));
        }
        if paths::is_within(folder, Path::new(other)) {
            return Err(format!("{} contains {}, which Juno already tracks: remove that one first", name(&path), name(other)));
        }
    }
    let mut changes = Map::new();
    let mut list: Vec<Value> = folders.into_iter().map(Value::from).collect();
    list.push(json!(path));
    changes.insert("tracked_folders".into(), Value::Array(list));
    if let Some(since) = since {
        let mut map = stored(home).get("folder_since").and_then(Value::as_object).cloned().unwrap_or_default();
        map.insert(path.clone(), json!(since));
        changes.insert("folder_since".into(), Value::Object(map));
    }
    save_changes(home, &changes).map_err(|e| e.to_string())
}

/// Stops tracking a folder matched by path (or legacy index fallback).
fn untrack_by_key(home: &Path, key: &str) -> Result<String, String> {
    let mut folders = tracked(home);
    let idx = if let Some(pos) = folders.iter().position(|f| canonical(f) == canonical(key)) {
        pos
    } else if let Ok(i) = key.parse::<usize>() {
        if i >= folders.len() {
            return Err("That folder is no longer tracked".into());
        }
        i
    } else {
        return Err("That folder is no longer tracked".into());
    };
    let gone = folders.remove(idx);
    let mut since = stored(home).get("folder_since").and_then(Value::as_object).cloned().unwrap_or_default();
    since.retain(|k, _| canonical(k) != canonical(&gone));
    let mut changes = Map::new();
    changes.insert("tracked_folders".into(), Value::Array(folders.into_iter().map(Value::from).collect()));
    changes.insert("folder_since".into(), Value::Object(since));
    save_changes(home, &changes).map_err(|e| e.to_string())?;
    Ok(Path::new(&gone).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(gone))
}

fn action(ui: &Panel, what: &str) {
    let home = home();
    let (verb, key) = what.split_once(':').unwrap_or((what, ""));
    match verb {
        "reset-hotkey" => change_hotkey(ui, DEFAULT_HOTKEY),
        "get-update" => crate::updates::open_page(),
        "engine" => crate::engine::action(ui, key),
        "run-setup" => HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.run_setup)())).unwrap_or(()),
        "rescan" => {
            HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.rescan)(false)));
            notice(ui, "Rescanning tracked folders…", false);
        }
        "rebuild" => {
            HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.rescan)(true)));
            notice(ui, "Rebuilding index from scratch…", false);
        }
        "clear-memory" => match clip_memory::clear_all(&home) {
            Ok(n) => {
                PAGE.with_borrow_mut(|p| p.clip_counts = (0, 0));
                notice(ui, &format!("Cleared {n} saved memor{}", if n == 1 { "y" } else { "ies" }), false);
                fill(ui);
            }
            Err(err) => notice(ui, &format!("Couldn’t clear memory: {err}"), true),
        },
        "add-folder" => {
            crate::dialogs::pick_folder(ui, "Add a folder to Juno", move |ui, folder| {
                match track(&home, &folder, None) {
                    Ok(()) => {
                        let name = folder.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        notice(ui, &format!("Added {name}: Juno is reading its files"), false);
                        HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.folders_changed)()));
                    }
                    Err(problem) => notice(ui, &problem, true),
                }
                fill(ui);
                refresh_async(ui);
            });
        }
        "remove-folder" => {
            match untrack_by_key(&home, key) {
                Ok(name) => {
                    notice(ui, &format!("Stopped tracking {name}"), false);
                    HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.folders_changed)()));
                }
                Err(problem) => notice(ui, &problem, true),
            }
            fill(ui);
            refresh_async(ui);
        }
        "open-chats" => {
            let folder = Settings::load(&home).chats_dir();
            let _ = std::fs::create_dir_all(&folder);
            if let Err(err) = crate::open_file(&folder.to_string_lossy(), None) {
                notice(ui, &err, true);
            }
        }
        "meaning" => {
            let running: Vec<String> = PAGE.with_borrow(|p| {
                MEANING_FILES.iter().filter(|k| p.downloads.contains_key(**k)).map(|k| k.to_string()).collect()
            });
            if running.is_empty() {
                PAGE.with_borrow_mut(|p| p.meaning_confirm = true);
            } else {
                for key in running {
                    cancel(&key);
                }
            }
            fill(ui);
        }
        "meaning-yes" => {
            PAGE.with_borrow_mut(|p| p.meaning_confirm = false);
            for key in MEANING_FILES {
                let can = PAGE.with_borrow(|p| {
                    p.model_states
                        .get(key)
                        .and_then(|s| s.as_ref())
                        .is_some_and(|s| s.r#where == "missing" && s.downloadable)
                });
                if can {
                    start_download(ui, key);
                }
            }
            update_download_rows(ui);
        }
        "meaning-no" => {
            PAGE.with_borrow_mut(|p| p.meaning_confirm = false);
            fill(ui);
        }
        "file" => {
            if PAGE.with_borrow(|p| p.downloads.contains_key(key)) {
                cancel(key);
            } else {
                PAGE.with_borrow_mut(|p| p.confirm = Some(key.to_string()));
            }
            update_download_rows(ui);
        }
        "file-no" => {
            PAGE.with_borrow_mut(|p| p.confirm = None);
            update_download_rows(ui);
        }
        "file-yes" => {
            PAGE.with_borrow_mut(|p| p.confirm = None);
            let state = PAGE.with_borrow(|p| p.model_states.get(key).cloned().flatten());
            match state {
                Some(state) if state.r#where == "juno" => remove_file(ui, key),
                Some(state) if state.r#where == "missing" && state.downloadable => start_download(ui, key),
                _ => {}
            }
            update_download_rows(ui);
        }
        _ => {
            crate::tools_ui::action(ui, verb, key);
        }
    }
}

fn cancel(key: &str) {
    PAGE.with_borrow(|p| {
        if let Some(download) = p.downloads.get(key) {
            download.cancel.store(true, Ordering::SeqCst);
        }
    });
}

pub fn start_download(ui: &Panel, key: &str) {
    if PAGE.with_borrow(|p| p.downloads.contains_key(key)) {
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    let total = models::size_of(key);
    PAGE.with_borrow_mut(|p| {
        p.downloads.insert(key.to_string(), Download { cancel: cancel.clone(), done: 0, total });
    });
    let (home, key, weak) = (home(), key.to_string(), ui.as_weak());
    let _ = std::thread::Builder::new().name(format!("download {key}")).spawn(move || {
        let mut last = Instant::now() - Duration::from_secs(1);
        let mut progress = |done: u64, total: u64| {
            if last.elapsed() >= Duration::from_millis(200) || done >= total {
                last = Instant::now();
                let key = key.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    PAGE.with_borrow_mut(|p| {
                        if let Some(d) = p.downloads.get_mut(&key) {
                            d.done = done;
                            d.total = total.max(1);
                        }
                    });
                    if PAGE.with_borrow(|p| p.shown.is_some()) {
                        update_download_rows(&ui);
                    }
                    if let Some(line) = download_status().filter(|_| !crate::INDEXING.with(|i| i.get())) {
                        ui.set_status(format!("● {line}").into());
                    }
                });
            }
        };
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if key == models::ENGINE {
                models::download_engine(&home, &mut progress, &cancel)
            } else {
                models::download(&home, &key, &mut progress, &cancel)
            }
        }))
        .unwrap_or_else(|_| Err(models::DownloadError::Failed("The download stopped unexpectedly. Try again.".into())));
        let _ = weak.upgrade_in_event_loop(move |ui| {
            PAGE.with_borrow_mut(|p| p.downloads.remove(&key));
            let title = FILES.iter().find(|f| f.0 == key).map(|f| f.1).unwrap_or("The file");
            match result {
                Ok(_) => {
                    notice(&ui, &format!("{title}: downloaded and checked"), false);
                    HOOKS.with_borrow(|h| h.as_ref().map(|h| (h.models_changed)()));
                }
                Err(error) => notice(&ui, &format!("{title}: {error}"), !matches!(error, models::DownloadError::Cancelled)),
            }
            crate::refresh_status(&ui);
            refresh_async(&ui);
        });
    });
}

fn remove_file(ui: &Panel, key: &str) {
    if !PAGE.with_borrow_mut(|p| p.removing.insert(key.to_string())) {
        return; // double-click guard
    }
    let (home, key, weak) = (home(), key.to_string(), ui.as_weak());
    let runtime = PAGE.with_borrow(|p| p.runtime.clone());
    let _ = std::thread::Builder::new().name("remove model".into()).spawn(move || {
        let result = if key == models::ENGINE {
            models::remove_engine(&home, runtime.as_deref())
        } else {
            models::remove(&home, &key, runtime.as_deref())
        };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            PAGE.with_borrow_mut(|p| p.removing.remove(&key));
            let title = FILES.iter().find(|f| f.0 == key).map(|f| f.1).unwrap_or("The file");
            match result {
                Ok(_) => notice(&ui, &format!("{title}: removed"), false),
                Err(error) => notice(&ui, &format!("{title}: {error}"), true),
            }
            // No spurious reindex after removing a model file; just refresh displayed states.
            refresh_async(&ui);
        });
    });
}

pub fn shown(ui: &Panel, open: bool) {
    PAGE.with_borrow_mut(|p| {
        p.shown = open.then(Instant::now);
        if !open {
            p.confirm = None;
            p.meaning_confirm = false;
        }
    });
    if open {
        notice(ui, "", false);
        crate::tools_ui::refresh(ui);
        fill(ui);
        refresh_async(ui);
    }
}

pub fn download_status() -> Option<String> {
    PAGE.with_borrow(|p| {
        if p.downloads.is_empty() {
            return None;
        }
        let done: u64 = p.downloads.values().map(|d| d.done).sum();
        let total: u64 = p.downloads.values().map(|d| d.total).sum();
        let what = if p.downloads.len() == 1 {
            let key = p.downloads.keys().next().unwrap();
            match key.as_str() {
                "embed-text" => "the search model".to_string(),
                "embed-pictures" => "the picture search model".to_string(),
                k if k == models::ENGINE => "the engine".to_string(),
                _ => "a model".to_string(),
            }
        } else {
            format!("{} files", p.downloads.len())
        };
        Some(format!("Downloading {what}… {} of {}", mb(done), mb(total)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_spelled_as_settings_keeps_them() {
        assert_eq!(spelling("k", true, true, false, false).unwrap(), "Ctrl+Alt+K");
        assert_eq!(spelling("\u{b}", true, true, false, false).unwrap(), "Ctrl+Alt+K");
        assert_eq!(spelling(" ", false, true, false, false).unwrap(), "Alt+Space");
        assert_eq!(spelling("\u{f70b}", false, false, false, false).unwrap(), "F8");
        assert_eq!(spelling("7", true, false, true, true).unwrap(), "Ctrl+Shift+Win+7");
        assert_eq!(spelling("!", true, true, true, false).unwrap(), "Ctrl+Alt+Shift+1");
        assert_eq!(spelling(")", true, false, true, false).unwrap(), "Ctrl+Shift+0");
        assert!(spelling("\u{0008}", true, false, false, false).is_err());
        assert!(spelling("\u{0009}", true, false, false, false).is_err());
        assert!(spelling("\u{000d}", true, false, false, false).is_err());
        assert!(spelling("k", false, false, true, false).is_err());
        assert!(spelling("\u{1b}", true, false, false, false).is_err());
    }

    #[test]
    fn steps_go_to_the_neighbouring_value() {
        assert_eq!(next_step(&KEEP_LOADED, 5, 1), 10);
        assert_eq!(next_step(&KEEP_LOADED, 5, -1), 5);
        assert_eq!(next_step(&KEEP_LOADED, 7, -1), 5);
        assert_eq!(next_step(&VIDEO_STEPS, 120, 1), 120);
        assert_eq!(next_step(&VIDEO_STEPS, 11, 1), 15);
        assert_eq!(duration_text(120), "2 hours");
        assert_eq!(duration_text(90), "90 minutes");
    }

    #[test]
    fn folders_inside_or_around_tracked_ones_are_refused() {
        // Use a folder outside %USERPROFILE%\AppData so the privacy guard allows tracking the test fixtures.
        let root = std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir());
        let base = root.join(format!("juno-settings-ui-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let parent = base.join("parent");
        let docs = parent.join("Docs");
        let docs_old = docs.join("Old");
        let docs2 = parent.join("Docs2");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&docs_old).unwrap();
        std::fs::create_dir_all(&docs2).unwrap();

        if juno_core::paths::forbidden_reason(&docs, Some(&home)).is_some() {
            assert!(track(&home, &docs, None).is_err());
        } else {
            track(&home, &docs, None).unwrap();
            assert!(track(&home, &docs, None).unwrap_err().contains("already tracks"));
            assert!(track(&home, &docs_old, None).unwrap_err().contains("inside"));
            assert!(track(&home, &parent, None).unwrap_err().contains("contains"));
            track(&home, &docs2, Some(1765800000.5)).unwrap();
            assert_eq!(tracked(&home).len(), 2);
            assert_eq!(untrack_by_key(&home, &docs2.to_string_lossy()).unwrap(), "Docs2");
            assert_eq!(stored(&home)["folder_since"], json!({}));
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
