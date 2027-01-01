//! The data folder and settings.json (see juno/config.py): ``Settings::load`` reads what the core needs, and
//! ``save_changes`` writes the file as Python's Settings.save does (the two apps share it).

use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde_json::{json, Map, Value};

/// Juno's data folder: JUNO_HOME, else %LOCALAPPDATA%\Juno (Windows), ~/Library/Application Support/Juno (macOS).
pub fn data_home() -> PathBuf {
    if let Some(base) = std::env::var_os("JUNO_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(base);
    }
    let root = match std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        Some(local) => PathBuf::from(local),
        None if cfg!(target_os = "macos") => home().join("Library").join("Application Support"),
        None => home(),
    };
    root.join("Juno")
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_default()
}

#[derive(Debug, Clone, Default)]
pub struct Settings {
    pub home: PathBuf,
    pub tracked_folders: Vec<PathBuf>,
    /// 'system' (Automatic) | 'dark' | 'light'
    pub theme: String,
    /// The shortcut that opens the panel, as Settings shows it ('Ctrl+Alt+L').
    pub hotkey: String,
    /// Read text in pictures, videos and scanned PDF pages (the OCR layer).
    pub ocr_enabled: bool,
    /// 'auto' (DirectML on a discrete GPU, else CPU) | 'gpu' | 'cpu'; OCR here runs on the CPU for now
    pub ocr_device: String,
    /// Seconds between the video frames OCR reads.
    pub video_interval: u64,
    /// AI-written passage contexts (contextual_chunks): the Rust indexer leaves an index with them to Python for now.
    pub contextual_chunks: bool,
    /// Folders tracked as "only new files from now on": folder → epoch seconds.
    pub folder_since: Vec<(String, f64)>,
    /// Search by meaning (the EmbeddingGemma vectors) is on.
    pub embed_enabled: bool,
    /// The indexing device: 'auto' (the GPU once its check passed) | 'cpu'.
    pub embed_device: String,
    /// Search runs on the CPU unless this is on.
    pub search_on_gpu: bool,
    pub embed_batch: usize,
    pub keep_alive_minutes: u64,
    /// CPU threads indexing may use; 0 = all but two.
    pub index_threads: usize,
    /// The share of memory Juno plans to stay within; None (the default off the Mac): no limit.
    pub memory_limit_percent: Option<u64>,
    pub picture_search: bool,
    /// Once a day, look for a newer Juno release (crate::updates) and say so once per version.
    pub check_updates: bool,
    /// Ask Juno: which provider writes answers (local | claude_code | codex | anthropic | openai | compatible) and its model.
    pub provider: String,
    pub model: String,
    pub compatible_base_url: String,
    /// Cloud providers the user has consented to send retrieved passages to.
    pub cloud_ok: Vec<String>,
    /// The answer model's device: 'auto' (GPU when available) | 'cpu'.
    pub device: String,
    /// Thinking, for models that support it (Claude: low | medium | high).
    pub effort: String,
    pub temperature: f64,
    /// Tokens the answer model on this PC reads at once.
    pub answer_context: i64,
    /// The model may add general knowledge, clearly labelled, after what the files say.
    pub answer_beyond_files: bool,
    pub save_chat_history: bool,
    /// Empty: JUNO_HOME\Chats.
    pub chats_folder: String,
    /// Code in the tracked folders is indexed for the MCP server's search_code tool.
    pub code_search: bool,
    /// Watch the tracked folders and index new and changed files automatically.
    pub auto_index: bool,
    /// Automatic indexing past the text layer also runs on battery.
    pub index_on_battery: bool,
    /// A notification names the files an indexing run indexed.
    pub index_notifications: bool,
    /// Use Windows native OCR (Windows.Media.Ocr) when available.
    pub native_ocr: bool,
    /// Opt-in screenshot & clipboard memory indexing.
    pub clip_memory: bool,
    /// Days before screenshot/clipboard memory items expire (minimum 1).
    pub clip_expire_days: u64,
    /// Pause background indexing automatically while a fullscreen game runs.
    pub game_auto_pause: bool,
    /// Use Windows EcoQoS efficiency mode for background indexing.
    pub eco_qos: bool,
    /// Register Explorer context menu integration.
    pub context_menu: bool,
    /// Browser bookmarks and sticky notes in the search bar (never for AI tools).
    pub personal_sources: bool,
    /// Temporarily pause all MCP tool calls.
    pub mcp_paused: bool,
}

impl Settings {
    /// Reads settings.json in ``home``; a missing or unreadable file gives the defaults (as Python does).
    pub fn load(home: &Path) -> Settings {
        let raw: Value = std::fs::read_to_string(home.join("settings.json"))
            .map(|t| t.trim_start_matches('\u{feff}').to_string())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or(Value::Null);
        let tracked_folders = raw
            .get("tracked_folders")
            .and_then(Value::as_array)
            .map(|items| items.iter().filter_map(Value::as_str).map(PathBuf::from).collect())
            .unwrap_or_default();
        let flag = |key: &str, default: bool| raw.get(key).and_then(Value::as_bool).unwrap_or(default);
        // int(value) in Python: a number, or a string of one
        let whole = |key: &str| -> Option<i64> {
            match raw.get(key)? {
                Value::Number(n) => n.as_f64().map(|f| f as i64),
                Value::String(s) => s.trim().parse().ok(),
                _ => None,
            }
        };
        let text = |key: &str, default: &str| raw.get(key).and_then(Value::as_str).unwrap_or(default).to_string();
        Settings {
            home: home.to_path_buf(),
            tracked_folders,
            theme: text("theme", "system"),
            hotkey: text("hotkey", if cfg!(target_os = "macos") { "Alt+Space" } else { "Ctrl+Alt+L" }),
            ocr_enabled: raw.get("ocr_enabled").and_then(Value::as_bool).unwrap_or(true),
            ocr_device: text("ocr_device", "auto"),
            video_interval: whole("video_interval").filter(|n| *n != 0).unwrap_or(10).max(1) as u64,
            contextual_chunks: raw.get("contextual_chunks").and_then(Value::as_bool).unwrap_or(false),
            folder_since: raw
                .get("folder_since")
                .and_then(Value::as_object)
                .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_f64()?))).collect())
                .unwrap_or_default(),
            embed_enabled: flag("embed_enabled", true),
            embed_device: text("embed_device", "auto"),
            search_on_gpu: flag("search_on_gpu", false),
            embed_batch: whole("embed_batch").filter(|n| *n > 0).unwrap_or(16) as usize,
            keep_alive_minutes: whole("keep_alive_minutes").unwrap_or(5).max(0) as u64,
            index_threads: whole("index_threads").unwrap_or(0).max(0) as usize,
            memory_limit_percent: whole("memory_limit_percent").filter(|n| *n > 0).map(|n| n as u64)
                .or(if cfg!(target_os = "macos") { Some(25) } else { None }),
            picture_search: flag("picture_search", true),
            check_updates: flag("check_updates", true),
            provider: text("provider", "local").replace("ollama", "local"),
            model: if raw.get("provider").and_then(Value::as_str) == Some("ollama") { String::new() } else { text("model", "") },
            compatible_base_url: text("compatible_base_url", ""),
            cloud_ok: raw
                .get("cloud_ok")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(String::from).collect())
                .unwrap_or_default(),
            device: text("device", "auto"),
            effort: text("effort", "off"),
            temperature: raw.get("temperature").and_then(Value::as_f64).unwrap_or(0.2),
            answer_context: whole("answer_context").or_else(|| whole("ollama_context")).unwrap_or(10240),
            answer_beyond_files: flag("answer_beyond_files", false),
            save_chat_history: flag("save_chat_history", true),
            chats_folder: text("chats_folder", ""),
            code_search: flag("code_search", true),
            auto_index: flag("auto_index", true),
            index_on_battery: flag("index_on_battery", false),
            index_notifications: flag("index_notifications", true),
            native_ocr: flag("native_ocr", cfg!(windows)),
            clip_memory: flag("clip_memory", false),
            clip_expire_days: whole("clip_expire_days").unwrap_or(30).max(1) as u64,
            game_auto_pause: flag("game_auto_pause", true),
            eco_qos: flag("eco_qos", true),
            context_menu: flag("context_menu", false),
            personal_sources: flag("personal_sources", false),
            mcp_paused: flag("mcp_paused", false),
        }
    }

    pub fn db_path(&self) -> PathBuf {
        self.home.join("index.sqlite")
    }

    pub fn code_db_path(&self) -> PathBuf {
        self.home.join("code.sqlite")
    }

    /// Where chats are saved (chats_folder, with %VARIABLES% expanded, else JUNO_HOME\Chats).
    pub fn chats_dir(&self) -> PathBuf {
        if self.chats_folder.trim().is_empty() {
            return self.home.join("Chats");
        }
        let expanded = regex::Regex::new(r"%([^%]+)%")
            .unwrap()
            .replace_all(&self.chats_folder, |m: &regex::Captures| std::env::var(&m[1]).unwrap_or_else(|_| m[0].to_string()))
            .into_owned();
        PathBuf::from(expanded)
    }
}

/// config.DEFAULTS, in its order: the keys settings.json keeps, and what a missing key means.
pub fn defaults() -> Map<String, Value> {
    let hotkey = if cfg!(target_os = "macos") { "Alt+Space" } else { "Ctrl+Alt+L" };
    let mem_limit = if cfg!(target_os = "macos") { json!(25) } else { Value::Null };
    let mut m = Map::new();
    for (k, v) in [
        ("tracked_folders", json!([])),
        ("folder_since", json!({})),
        ("setup_done", json!(false)),
        ("auto_index", json!(true)),
        ("provider", json!("local")),
        ("model", json!("")),
        ("compatible_base_url", json!("")),
        ("cloud_ok", json!([])),
        ("device", json!("auto")),
        ("effort", json!("off")),
        ("temperature", json!(0.2)),
        ("top_k", json!(6)),
        ("keep_alive_minutes", json!(5)),
        ("answer_context", json!(10240)),
        ("answer_beyond_files", json!(false)),
        ("rerank_enabled", json!(false)),
        ("rerank_model", json!("bge-reranker-v2-m3")),
        ("contextual_chunks", json!(false)),
        ("save_chat_history", json!(true)),
        ("chats_folder", json!("")),
        ("embed_enabled", json!(true)),
        ("embed_device", json!("auto")),
        ("search_on_gpu", json!(false)),
        ("embed_batch", json!(16)),
        ("model_download_asked", json!(false)),
        ("ocr_enabled", json!(true)),
        ("ocr_device", json!("auto")),
        ("video_interval", json!(10)),
        ("picture_search", json!(true)),
        ("code_search", json!(true)),
        ("index_threads", json!(0)),
        ("memory_limit_percent", mem_limit),
        ("index_on_battery", json!(false)),
        ("index_notifications", json!(true)),
        ("native_ocr", json!(cfg!(windows))),
        ("clip_memory", json!(false)),
        ("clip_expire_days", json!(30)),
        ("game_auto_pause", json!(true)),
        ("eco_qos", json!(true)),
        ("context_menu", json!(false)),
        ("personal_sources", json!(false)),
        ("mcp_paused", json!(false)),
        ("reduce_motion", json!(false)),
        ("theme", json!("system")),
        ("hotkey", json!(hotkey)),
        ("sidebar_collapsed", json!(false)),
        ("start_with_windows_configured", json!(false)),
        ("check_updates", json!(true)),
    ] {
        m.insert(k.to_string(), v);
    }
    m
}

static SAVING: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

fn apply_loaded(loaded: &Map<String, Value>) -> Map<String, Value> {
    let mut settings = defaults();
    for (key, value) in loaded {
        if settings.contains_key(key) {
            settings.insert(key.clone(), value.clone());
        }
    }
    if !loaded.contains_key("answer_context") {
        if let Some(n) = loaded.get("ollama_context").filter(|v| v.is_i64() || v.is_u64()) {
            settings.insert("answer_context".into(), n.clone());
        }
    }
    if loaded.get("provider").and_then(Value::as_str) == Some("ollama") {
        settings.insert("provider".into(), json!("local"));
        settings.insert("model".into(), json!(""));
    }
    settings
}

/// The stored settings as Python's Settings holds them after loading: the defaults, the file's known keys over them,
/// and its old keys migrated (config.migrate).
pub fn stored(home: &Path) -> Map<String, Value> {
    let loaded: Option<Map<String, Value>> = std::fs::read_to_string(home.join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(t.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v.as_object().cloned());
    match loaded {
        Some(loaded) => apply_loaded(&loaded),
        None => defaults(),
    }
}

fn lock_file(home: &Path) -> std::io::Result<File> {
    let file = OpenOptions::new().create(true).append(true).read(true).open(home.join("settings.lock"))?;
    file.lock()?;
    Ok(file)
}

fn temp_path(path: &Path) -> PathBuf {
    let tid = format!("{:?}", std::thread::current().id()).replace(['(', ')'], "");
    path.with_extension(format!("{}.{tid}.tmp", std::process::id()))
}

/// Applies ``changes`` to settings.json and saves it as Python does: only the keys of ``defaults()``, in their order,
/// as json.dumps(indent=2), through a temporary file. Unknown keys in ``changes`` are dropped, as Python's save drops
/// them.
pub fn save_changes(home: &Path, changes: &Map<String, Value>) -> std::io::Result<()> {
    let _held = SAVING.lock().unwrap();
    std::fs::create_dir_all(home)?;
    let lock = lock_file(home)?;
    let path = home.join("settings.json");
    let mut settings = match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == ErrorKind::NotFound => defaults(),
        Err(e) => {
            let _ = lock.unlock();
            return Err(e);
        }
        Ok(text) => {
            let parsed = serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}'))
                .map_err(|e| std::io::Error::new(ErrorKind::InvalidData, format!("settings.json could not be parsed: {e}")));
            let map = parsed.and_then(|v| {
                v.as_object().cloned().ok_or_else(|| std::io::Error::new(ErrorKind::InvalidData, "settings.json is not a JSON object"))
            });
            match map {
                Ok(loaded) => apply_loaded(&loaded),
                Err(e) => {
                    let _ = lock.unlock();
                    return Err(e);
                }
            }
        }
    };
    for (key, value) in changes {
        if settings.contains_key(key) {
            settings.insert(key.clone(), value.clone());
        }
    }
    let temp = temp_path(&path);
    let text = crate::extract::python_json_pretty(&Value::Object(settings));
    // Python writes text files with the platform's line endings
    let text = if cfg!(windows) { text.replace('\n', "\r\n") } else { text };
    let result = std::fs::write(&temp, text).and_then(|_| std::fs::rename(&temp, &path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    let _ = lock.unlock();
    result
}
