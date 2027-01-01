//! Brings the index up to date with the tracked folders: a port of Index.update in juno/index.py, layers 1 and 2.
//!
//! * Layer 1, names: every new file gets a files row and a name-only passage, so it is findable by name at once.
//! * Layer 2, text: new and changed documents are read (several at a time, on worker threads) and their passages
//!   written as Python writes them: the same rows, location JSON, search text (with its header line) and
//!   "pending" layer rows for scanned PDF pages.
//!
//! * Layer 3, meaning: passages without a vector are embedded (with an embedder), as Python's _embed_missing does.
//!
//! * The code layer, for AI tools (search_code): code files of the scanned folders are chunked into code.sqlite and
//!   embedded (crate::code_index); with code search off, code.sqlite is deleted.
//!
//! * Layer 4, OCR: pictures, video frames and scanned PDF pages are read by OCR (crate::ocr) on worker threads, their
//!   results kept in media_cache by content hash, so a copied or renamed file is not read again.
//!
//! * Layer 5, pictures: a vector for every picture, up to 8 keyframes per video and each scanned PDF page, from the
//!   embedding model itself (its picture projector), so a text query finds a picture by what it shows.
//!
//! PDF tables are still the Python app's: an index written here is one the Python app carries on from, and Python's
//! next update finds nothing to re-read or re-embed.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, LazyLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::{json, Value};

use crate::extract::{self, chunk_header, name_only, python_float, python_json, suffix, ExtractError, Passage};
use crate::code_index::{self, CodeFile, CodeIndexWriter};
use crate::embed::{Embedder, SIGNATURE};
pub use crate::paths::looks_secret;
use crate::paths::{is_online_only_cloud, is_reparse_link, normcase, ntfs_file_id, skip_dir};
use crate::settings::Settings;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS files(path TEXT PRIMARY KEY, root TEXT, mtime_ns INTEGER, size INTEGER, status TEXT, error TEXT,
                                 passages INTEGER, indexed_at REAL);
CREATE INDEX IF NOT EXISTS files_root ON files(root);
CREATE TABLE IF NOT EXISTS file_ids(path TEXT PRIMARY KEY, file_id BLOB);
CREATE TABLE IF NOT EXISTS segments(id INTEGER PRIMARY KEY, path TEXT, ord INTEGER, kind TEXT, text TEXT, location TEXT);
CREATE INDEX IF NOT EXISTS segments_path ON segments(path);
CREATE VIRTUAL TABLE IF NOT EXISTS fts USING fts5(text, name, tokenize='unicode61 remove_diacritics 2');
CREATE TABLE IF NOT EXISTS vectors(segment_id INTEGER PRIMARY KEY, dim INTEGER, vector BLOB);
CREATE INDEX IF NOT EXISTS vectors_dim ON vectors(dim);
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS contexts(key TEXT PRIMARY KEY, signature TEXT, context TEXT);
CREATE TABLE IF NOT EXISTS pdf_tables(path TEXT PRIMARY KEY, reader TEXT);
CREATE TABLE IF NOT EXISTS layers(path TEXT, layer TEXT, signature TEXT, status TEXT, error TEXT, detail TEXT,
                                  seconds REAL, done_at REAL, PRIMARY KEY(path, layer));
CREATE TABLE IF NOT EXISTS media_cache(hash TEXT, layer TEXT, signature TEXT, payload BLOB, used_at REAL,
                                       PRIMARY KEY(hash, layer, signature));
";
pub const SCHEMA_VERSION: &str = "3";
pub const ENRICH_VERSION: &str = "header-v1";
const EMBED_PAGE: usize = 2000; // passages read from the database at a time while embedding
/// Name passages of "only new files" folders' old files get no vector.
const NOT_SKIPPED: &str = "s.path NOT IN (SELECT path FROM files WHERE status='skipped')";
const OCR_VERSION: &str = "rapidocr-v1";
/// Text read by Windows.Media.Ocr: read again once Juno's own (more accurate) models are there.
const OCR_VERSION_WINDOWS: &str = "windows-ocr-v1";
/// v2: llama.cpp picture vectors at 512 pixels.
const PICTURE_VERSION: &str = "picture-v2:512";
/// Python caches a PDF's OCR read with its tables, which the Rust reader does not read yet: Rust reads go under
/// their own key, and a cached read with tables (Python's) is taken as it is.
const PDF_READER: &str = "tables-v1";
const PDF_OCR_WITHOUT_TABLES: &str = "no-tables";
const LOSSLESS: &[&str] = &[".png", ".bmp", ".gif", ".webp", ".tif", ".tiff"];
const CACHE_DAYS: f64 = 180.0;
const REREAD_FOR_ENRICH: &[&str] = &[".docx", ".pptx", ".xlsx", ".md", ".markdown", ".txt"];
const SKIPPED_NOTE: &str = "Already in the folder when it was tracked with only new files: found by its name only";

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub phase: &'static str,
    pub done: usize,
    pub total: usize,
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Summary {
    pub found: usize,
    pub changed: usize,
    pub unchanged: usize,
    pub skipped: usize,
    pub removed: usize,
    /// Files older than a folder's "only new files" moment that had been read in full: back to their name only.
    #[serde(skip_serializing_if = "is_zero")]
    pub demoted: usize,
    pub indexed: usize,
    /// The first few files counted in ``indexed``, for the app's notification (not part of the logged summary).
    #[serde(skip)]
    pub indexed_paths: Vec<String>,
    pub errors: usize,
    pub embedded: usize,
    pub unsupported: usize,
    pub warnings: Vec<String>,
    pub seconds_to_names: Option<f64>,
    pub seconds_to_text: Option<f64>,
    pub seconds_to_core: Option<f64>,
    pub seconds: f64,
    pub threads: usize,
    pub code_files: usize,
    pub code_embedded: usize,
    /// 'battery' when an automatic run stopped after the text layer to wait for mains power.
    pub paused: Option<String>,
    /// 'cpu' when OCR ran, else 'off'.
    pub ocr_device: String,
    pub ocr_read: usize,
    pub cache_hits: usize,
    pub pictures_embedded: usize,
}

impl Summary {
    fn add_indexed(&mut self, path: &str) {
        self.indexed += 1;
        if self.indexed_paths.len() < 3 {
            self.indexed_paths.push(path.to_string());
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Stat {
    mtime_ns: i64,
    size: i64,
    /// The later of modified and created, in epoch seconds (_file_time in Python).
    file_time: f64,
    /// True for online-only cloud placeholders (OneDrive Files On-Demand): index by name only, never open.
    online_only: bool,
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

// ------------------------------------------------------------------ files on disk

#[cfg(windows)]
fn stat_of(meta: &std::fs::Metadata) -> Stat {
    use std::os::windows::fs::MetadataExt;
    const EPOCH: i128 = 116_444_736_000_000_000; // 1601 → 1970 in 100 ns ticks
    let mtime_100ns = meta.last_write_time() as i128 - EPOCH;
    let mtime_ns = (mtime_100ns * 100).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    let created = (meta.creation_time() as i128 - EPOCH) as f64 / 1e7;
    let size = (meta.len() as i128).clamp(0, i64::MAX as i128) as i64;
    Stat {
        mtime_ns,
        size,
        file_time: (mtime_ns as f64 / 1e9).max(created),
        online_only: is_online_only_cloud(meta),
    }
}

#[cfg(not(windows))]
fn stat_of(meta: &std::fs::Metadata) -> Stat {
    let seconds = |t: std::io::Result<SystemTime>| t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
    let mtime = seconds(meta.modified()).unwrap_or_default();
    let created = seconds(meta.created()).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    let mtime_ns = (mtime.as_nanos() as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    let size = (meta.len() as i128).clamp(0, i64::MAX as i128) as i64;
    Stat {
        mtime_ns,
        size,
        file_time: mtime.as_secs_f64().max(created),
        online_only: false,
    }
}

/// How many files Juno would look at in ``root`` (setup's counts: the index's own walk, nothing is read).
pub fn count_files(root: &Path) -> usize {
    discover(root).len()
}

/// Every regular file under ``root`` Juno may read (discover in Python): links, junctions, hidden and system
/// entries, dot-folders and credential-looking files are skipped, and nothing outside ``root`` is returned.
/// Online-only OneDrive cloud placeholders are returned with `online_only = true` so they are indexed by name only
/// without hydrating them; hydrated OneDrive files and WOF-compressed files are indexed in full.
fn discover(root: &Path) -> Vec<(String, Stat)> {
    let mut found = vec![];
    let mut pending = vec![root.to_path_buf()];
    while let Some(base) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&base) else { continue };
        for entry in entries.flatten() {
            // On Windows, entry.metadata() uses cached attributes from FindNextFileW (no extra syscall per file).
            #[cfg(windows)]
            let Ok(meta) = entry.metadata() else { continue };
            #[cfg(not(windows))]
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if meta.file_attributes() & (0x2 | 0x4) != 0 {
                    continue; // hidden and system entries
                }
            }
            if is_reparse_link(&meta) {
                continue; // symlinks and junctions only (keeps OneDrive cloud folders & WOF-compressed files)
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if meta.is_dir() {
                if !skip_dir(&name) {
                    pending.push(entry.path());
                }
            } else if meta.is_file() && !name.starts_with('.') && !name.starts_with("~$") && !looks_secret(&name) {
                found.push((entry.path().to_string_lossy().into_owned(), stat_of(&meta)));
            }
        }
    }
    found
}

/// The code files under ``root`` as discovery finds them (the code layer's input; the CLI's code-index command).
pub fn code_files(root: &Path) -> Vec<CodeFile> {
    discover(root)
        .into_iter()
        .filter(|(p, st)| !st.online_only && code_index::is_code(p))
        .map(|(path, st)| CodeFile { path, size: st.size as u64, mtime_ns: st.mtime_ns })
        .collect()
}

/// File-name words for the FTS name column: 'Q3_budget-final.xlsx' → 'Q3 budget final xlsx'.
pub fn name_terms(path: &str) -> String {
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\W_]+").unwrap());
    let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    SPLIT.split(&name).collect::<Vec<_>>().join(" ")
}

/// os.path.normcase(os.path.realpath(path)): how folders are compared.
fn canonical(path: &Path) -> String {
    crate::paths::canonical(&path.to_string_lossy())
}

fn norm_root(s: &str) -> String {
    let sep = if cfg!(windows) { '\\' } else { '/' };
    normcase(s).trim_end_matches(sep).to_string()
}

fn is_sharing_violation(error: &str) -> bool {
    error.contains("os error 32") || error.contains("os error 33")
}

// ------------------------------------------------------------------ the database

fn open(db: &Path) -> Result<Connection, String> {
    let con = Connection::open(db).map_err(|e| e.to_string())?;
    con.busy_timeout(Duration::from_secs(30)).map_err(|e| e.to_string())?;
    con.pragma_update(None, "journal_mode", "WAL").map_err(|e| e.to_string())?;
    con.pragma_update(None, "synchronous", "NORMAL").map_err(|e| e.to_string())?;
    con.execute_batch(SCHEMA).map_err(|e| e.to_string())?;
    let version: Option<String> =
        con.query_row("SELECT value FROM meta WHERE key='schema_version'", [], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
    match version.as_deref() {
        Some(SCHEMA_VERSION) => {}
        None if con.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0)).unwrap_or(0) == 0 => {
            set_meta(&con, "schema_version", SCHEMA_VERSION)?; // a new index
        }
        _ => return Err("This index was made by an older Juno: open it in the Juno app once to bring it up to date".into()),
    }
    Ok(con)
}

fn set_meta(con: &Connection, key: &str, value: &str) -> Result<(), String> {
    con.execute("INSERT OR REPLACE INTO meta VALUES(?1,?2)", params![key, value]).map(|_| ()).map_err(|e| e.to_string())
}

fn touch_vectors(con: &Connection) -> Result<(), String> {
    set_meta(con, "vectors_version", &python_float(now()))
}

fn delete_segments(con: &Connection, ids: &[i64]) -> Result<(), String> {
    for batch in ids.chunks(500) {
        let marks = vec!["?"; batch.len()].join(",");
        for sql in [
            format!("DELETE FROM fts WHERE rowid IN ({marks})"),
            format!("DELETE FROM vectors WHERE segment_id IN ({marks})"),
            format!("DELETE FROM segments WHERE id IN ({marks})"),
        ] {
            con.execute(&sql, rusqlite::params_from_iter(batch)).map_err(|e| e.to_string())?;
        }
    }
    if !ids.is_empty() {
        touch_vectors(con)?;
    }
    Ok(())
}

fn ids_of(con: &Connection, sql: &str, path: &str) -> Result<Vec<i64>, String> {
    let mut statement = con.prepare_cached(sql).map_err(|e| e.to_string())?;
    let ids = statement.query_map([path], |r| r.get(0)).map_err(|e| e.to_string())?.collect::<Result<Vec<i64>, _>>();
    ids.map_err(|e| e.to_string())
}

/// Everything about these files but their files rows: passages, full-text rows, vectors, PDF tables, layers.
fn delete_passages(con: &Connection, files: &[String]) -> Result<(), String> {
    let mut vec_deleted = 0usize;
    for path in files {
        let ids = ids_of(con, "SELECT id FROM segments WHERE path=?1", path)?;
        for batch in ids.chunks(500) {
            let marks = vec!["?"; batch.len()].join(",");
            con.execute(&format!("DELETE FROM fts WHERE rowid IN ({marks})"), rusqlite::params_from_iter(batch)).map_err(|e| e.to_string())?;
            vec_deleted += con
                .execute(&format!("DELETE FROM vectors WHERE segment_id IN ({marks})"), rusqlite::params_from_iter(batch))
                .map_err(|e| e.to_string())?;
        }
        for sql in ["DELETE FROM segments WHERE path=?1", "DELETE FROM pdf_tables WHERE path=?1", "DELETE FROM layers WHERE path=?1"] {
            con.execute(sql, [path]).map_err(|e| e.to_string())?;
        }
    }
    if vec_deleted > 0 {
        touch_vectors(con)?;
    }
    Ok(())
}

fn delete_files(con: &mut Connection, files: &[String]) -> Result<(), String> {
    if files.is_empty() {
        return Ok(());
    }
    let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    delete_passages(&tx, files)?;
    for batch in files.chunks(500) {
        let marks = vec!["?"; batch.len()].join(",");
        tx.execute(&format!("DELETE FROM files WHERE path IN ({marks})"), rusqlite::params_from_iter(batch)).map_err(|e| e.to_string())?;
        tx.execute(&format!("DELETE FROM file_ids WHERE path IN ({marks})"), rusqlite::params_from_iter(batch)).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())
}

/// Files that were renamed or moved, within a tracked folder or between two, keep their passages, OCR and vectors: each
/// file that left its place is matched with a new one by NTFS file id, size and time, and its rows follow it. Returns
/// the ids of files that are really new. Files indexed before Juno kept ids get theirs here, once.
fn follow_moves(con: &mut Connection, roots: &Roots, listed: &HashMap<String, Vec<(String, Stat)>>) -> Result<HashMap<String, [u8; 16]>, String> {
    let rows: Vec<(String, String, i64, i64, Option<Vec<u8>>)> = con
        .prepare("SELECT f.path, f.root, f.mtime_ns, f.size, i.file_id FROM files f LEFT JOIN file_ids i ON i.path = f.path")
        .and_then(|mut s| {
            s.query_map([], |r| {
                Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get::<_, Option<i64>>(2)?.unwrap_or(0), r.get::<_, Option<i64>>(3)?.unwrap_or(0), r.get(4)?))
            })?
            .collect()
        })
        .map_err(|e: rusqlite::Error| e.to_string())?;
    let known: HashSet<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    let present: HashMap<&str, &Stat> = listed.values().flatten().map(|(p, st)| (p.as_str(), st)).collect();
    let mut gone: HashMap<[u8; 16], Vec<(&str, i64, i64)>> = HashMap::new();
    let mut without_id: Vec<&str> = vec![];
    for (path, root, mtime, size, id) in &rows {
        match present.get(path.as_str()) {
            // gone from a folder that could be listed (not from a drive that is unplugged)
            None if listed.contains_key(root) => {
                if let Some(id) = id.as_deref().and_then(|b| <[u8; 16]>::try_from(b).ok()) {
                    gone.entry(id).or_default().push((path, *mtime, *size));
                }
            }
            Some(st) if id.is_none() && !st.online_only => without_id.push(path),
            _ => {}
        }
    }
    let mut ids = HashMap::new();
    let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    for path in without_id {
        if let Some(id) = ntfs_file_id(Path::new(path)) {
            tx.prepare_cached("INSERT OR REPLACE INTO file_ids VALUES(?1,?2)")
                .and_then(|mut s| s.execute(params![path, id.as_slice()]))
                .map_err(|e| e.to_string())?;
        }
    }
    for (root, found) in listed {
        for (path, st) in found.iter().filter(|(p, st)| !st.online_only && !known.contains(p.as_str())) {
            let Some(id) = ntfs_file_id(Path::new(path)) else { continue };
            let old = gone.get_mut(&id).and_then(|g| {
                let at = g.iter().position(|(_, m, s)| *m == st.mtime_ns && *s == st.size)?;
                Some(g.swap_remove(at).0)
            });
            match old {
                Some(old) if suffix(old) == suffix(path) => migrate_file(&tx, roots, old, path, root, &id)?,
                _ => {
                    ids.insert(path.clone(), id);
                }
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(ids)
}

/// Migrates a renamed/moved file (matched by 128-bit NTFS FileId + size + mtime) in place without re-reading or re-embedding.
fn migrate_file(con: &Connection, roots: &Roots, old_path: &str, new_path: &str, new_root: &str, fid: &[u8; 16]) -> Result<(), String> {
    con.execute("UPDATE files SET path=?1, root=?2 WHERE path=?3", params![new_path, new_root, old_path]).map_err(|e| e.to_string())?;
    con.execute("UPDATE segments SET path=?1 WHERE path=?2", params![new_path, old_path]).map_err(|e| e.to_string())?;
    con.execute("UPDATE layers SET path=?1 WHERE path=?2", params![new_path, old_path]).map_err(|e| e.to_string())?;
    con.execute("UPDATE pdf_tables SET path=?1 WHERE path=?2", params![new_path, old_path]).map_err(|e| e.to_string())?;
    con.execute("DELETE FROM file_ids WHERE path=?1", [old_path]).map_err(|e| e.to_string())?;
    con.execute("INSERT OR REPLACE INTO file_ids VALUES(?1,?2)", params![new_path, fid.as_slice()]).map_err(|e| e.to_string())?;
    let name = name_terms(new_path);
    let segs: Vec<(i64, String, String, String)> = con
        .prepare_cached("SELECT id, kind, text, location FROM segments WHERE path=?1")
        .and_then(|mut s| {
            s.query_map([new_path], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                ))
            })?
            .collect()
        })
        .map_err(|e: rusqlite::Error| e.to_string())?;
    for (id, kind, text, location) in segs {
        if kind == "picture" {
            continue;
        }
        let loc = serde_json::from_str::<Value>(if location.is_empty() { "{}" } else { &location })
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let passage = if kind == "file" {
            // found by its name: the new one
            let passage = name_only(new_path);
            con.execute("UPDATE segments SET text=?1 WHERE id=?2", params![passage.text, id]).map_err(|e| e.to_string())?;
            passage
        } else {
            Passage { kind, text, loc }
        };
        let new_search = search_text(roots, new_path, &passage);
        con.prepare_cached("UPDATE fts SET text=?1, name=?2 WHERE rowid=?3")
            .and_then(|mut s| s.execute(params![new_search, name, id]))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn insert_passage(con: &Connection, path: &str, order: i64, passage: &Passage, search_text: &str, name: &str) -> Result<i64, String> {
    con.prepare_cached("INSERT INTO segments(path,ord,kind,text,location) VALUES(?1,?2,?3,?4,?5)")
        .and_then(|mut s| s.execute(params![path, order, passage.kind, passage.text, python_json(&Value::Object(passage.loc.clone()))]))
        .map_err(|e| e.to_string())?;
    let id = con.last_insert_rowid();
    con.prepare_cached("INSERT INTO fts(rowid,text,name) VALUES(?1,?2,?3)")
        .and_then(|mut s| s.execute(params![id, search_text, name]))
        .map_err(|e| e.to_string())?;
    Ok(id)
}

fn files_row(con: &Connection, path: &str, root: &str, st: &Stat, status: &str, error: &str, passages: usize) -> Result<(), String> {
    con.prepare_cached("INSERT OR REPLACE INTO files VALUES(?1,?2,?3,?4,?5,?6,?7,?8)")
        .and_then(|mut s| s.execute(params![path, root, st.mtime_ns, st.size, status, error, passages as i64, now()]))
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------------ the run

struct Roots {
    /// (canonical root, its key as files.root stores it)
    roots: Vec<(PathBuf, String)>,
}

impl Roots {
    /// 'Downloads › Reports' for a file in Downloads\Reports (display_folder in Python).
    fn folder(&self, path: &str) -> String {
        let lowered = if cfg!(windows) { path.to_lowercase() } else { path.to_string() };
        let sep = std::path::MAIN_SEPARATOR;
        let parent = Path::new(path).parent().unwrap_or(Path::new(""));
        for (root, key) in &self.roots {
            let r = if cfg!(windows) { key.to_lowercase() } else { key.clone() };
            if lowered == r || lowered.starts_with(&format!("{}{sep}", r.trim_end_matches(sep))) {
                let skip = root.components().count();
                let mut parts = vec![root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()];
                parts.extend(parent.components().skip(skip).map(|c| c.as_os_str().to_string_lossy().into_owned()));
                return parts.join(" › ");
            }
        }
        parent.to_string_lossy().into_owned()
    }
}

/// What layer 2 made of one file.
struct Read {
    status: &'static str,
    error: String,
    passages: Vec<Passage>,
    deferred: Vec<i64>,
}

fn read_file(path: &str) -> Read {
    if extract::is_media(&suffix(path)) {
        // a picture or video: its name until OCR and picture vectors (the Python app's layers) read it
        return Read { status: "ok", error: String::new(), passages: vec![name_only(path)], deferred: vec![] };
    }
    let mut deferred = vec![];
    match extract::extract(path, &mut deferred) {
        Ok(passages) if passages.is_empty() && !deferred.is_empty() => {
            Read { status: "ok", error: String::new(), passages: vec![name_only(path)], deferred } // a scan: its name until OCR
        }
        Ok(passages) if passages.is_empty() => Read { status: "error", error: "No readable text".into(), passages, deferred },
        Ok(passages) => Read { status: "ok", error: String::new(), passages, deferred },
        Err(ExtractError::Unsupported(reason)) => Read { status: "unsupported", error: reason, passages: vec![], deferred: vec![] },
        Err(ExtractError::Failed(error)) => {
            Read { status: "error", error: error.chars().take(300).collect(), passages: vec![], deferred: vec![] }
        }
    }
}

fn search_text(roots: &Roots, path: &str, passage: &Passage) -> String {
    if passage.kind == "file" {
        return passage.text.clone();
    }
    let header = chunk_header(path, &roots.folder(path), &passage.kind, &passage.loc);
    [header.as_str(), passage.text.as_str()].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("\n")
}

/// Stores one file's layer-2 result (_write in Python, clear=True): everything about the file goes first; passages
/// that read the same as before keep their vectors, so an edited file only re-embeds what changed.
fn write(con: &Connection, roots: &Roots, root: &str, path: &str, st: &Stat, read: &Read, ocr_on: bool) -> Result<(), String> {
    let mut kept: HashMap<String, (i64, Vec<u8>)> = HashMap::new();
    {
        let mut statement = con
            .prepare_cached(
                "SELECT f.text, v.dim, v.vector FROM segments s JOIN fts f ON f.rowid = s.id \
                 JOIN vectors v ON v.segment_id = s.id WHERE s.path=?1 AND s.kind != 'picture'",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement.query_map([path], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?)))).map_err(|e| e.to_string())?;
        for row in rows.flatten() {
            kept.insert(row.0, row.1);
        }
    }
    delete_passages(con, &[path.to_string()])?;
    let name = name_terms(path);
    for (order, passage) in read.passages.iter().enumerate() {
        let text = search_text(roots, path, passage);
        let id = insert_passage(con, path, order as i64, passage, &text, &name)?;
        if let Some((dim, vector)) = kept.get(&text) {
            con.execute("INSERT OR REPLACE INTO vectors VALUES(?1,?2,?3)", params![id, dim, vector]).map_err(|e| e.to_string())?;
        }
    }
    files_row(con, path, root, st, read.status, &read.error, read.passages.len())?;
    if suffix(path) == ".pdf" {
        con.execute("DELETE FROM pdf_tables WHERE path=?1", [path]).map_err(|e| e.to_string())?; // tables are read later
    }
    if read.status == "ok" && !read.deferred.is_empty() {
        let detail = python_json(&json!({"pages": read.deferred}));
        let mut layers = vec![("picture", "")];
        if ocr_on {
            layers.push(("ocr", OCR_VERSION));
        }
        for (layer, signature) in layers {
            con.execute("INSERT OR REPLACE INTO layers VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![path, layer, signature, "pending", "", detail, 0.0, now()])
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Whether layer 2 must (re)read a file (_needs_text in Python).
fn needs_text(path: &str, st: &Stat, known: Option<&(i64, i64, String)>, reread_documents: bool, force: bool) -> bool {
    if st.online_only {
        return false; // never hydrate OneDrive online-only files
    }
    let suffix = suffix(path);
    let media = extract::is_media(&suffix);
    if force {
        return extract::unsupported_reason(path).is_none() && !media;
    }
    let Some((mtime, size, status)) = known else {
        return extract::unsupported_reason(path).is_none() && !media;
    };
    let changed = (*mtime, *size) != (st.mtime_ns, st.size);
    if status == "skipped" {
        return changed;
    }
    if changed || status == "pending" {
        return true;
    }
    if status == "unsupported" && extract::MAIL_SUFFIXES.contains(&suffix.as_str()) {
        return true; // indexed before Juno could read emails
    }
    if reread_documents && REREAD_FOR_ENRICH.contains(&suffix.as_str()) {
        return true;
    }
    media && status != "ok"
}

/// OCR switched off: passages read by OCR leave the index. Switched back on: scanned PDF pages are queued again.
fn ocr_switch(con: &mut Connection, ocr_on: bool, meta: &HashMap<String, String>) -> Result<(), String> {
    let now_value = if ocr_on { "1" } else { "0" };
    let previous = meta.get("ocr_enabled").map(String::as_str);
    if previous == Some(now_value) {
        return Ok(());
    }
    let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    if !ocr_on && previous == Some("1") {
        let rows: Vec<(i64, String)> = tx
            .prepare("SELECT id, path FROM segments WHERE json_extract(location, '$.ocr')")
            .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(|e: rusqlite::Error| e.to_string())?;
        delete_segments(&tx, &rows.iter().map(|r| r.0).collect::<Vec<_>>())?;
        tx.execute("DELETE FROM layers WHERE layer='ocr'", []).map_err(|e| e.to_string())?;
        let paths: HashSet<&String> = rows.iter().map(|r| &r.1).collect();
        for path in paths {
            let left: i64 = tx
                .query_row("SELECT count(*) FROM segments WHERE path=?1 AND kind != 'picture'", [path], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            if left == 0 {
                let passage = name_only(path);
                insert_passage(&tx, path, 0, &passage, &passage.text, &name_terms(path))?;
            }
            tx.execute("UPDATE files SET passages=(SELECT count(*) FROM segments WHERE path=?1 AND ord >= 0) WHERE path=?1", [path])
                .map_err(|e| e.to_string())?;
        }
    } else if ocr_on && previous == Some("0") {
        tx.execute(
            "INSERT OR IGNORE INTO layers SELECT path, 'ocr', ?1, 'pending', '', detail, 0, ?2 FROM layers \
             WHERE layer='picture' AND detail IS NOT NULL",
            params![OCR_VERSION, now()],
        )
        .map_err(|e| e.to_string())?;
    }
    set_meta(&tx, "ocr_enabled", now_value)?;
    tx.commit().map_err(|e| e.to_string())
}

/// Rewrites what search sees for every passage after the header format changed; changed passages lose their vector.
fn refresh_search_text(con: &mut Connection, roots: &Roots) -> Result<(), String> {
    let rows: Vec<(i64, String, String, String, String, String)> = con
        .prepare("SELECT s.id, s.path, s.kind, s.text, s.location, f.text FROM segments s JOIN fts f ON f.rowid = s.id")
        .and_then(|mut s| {
            s.query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<String>>(3)?.unwrap_or_default(), r.get::<_, Option<String>>(4)?.unwrap_or_default(), r.get::<_, Option<String>>(5)?.unwrap_or_default()))
            })?
            .collect()
        })
        .map_err(|e: rusqlite::Error| e.to_string())?;
    let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    let mut changed = 0;
    for (id, path, kind, text, location, old) in rows {
        let loc = serde_json::from_str::<Value>(if location.is_empty() { "{}" } else { &location })
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        let new = search_text(roots, &path, &Passage { kind, text, loc });
        if new != old {
            tx.execute("UPDATE fts SET text=?1 WHERE rowid=?2", params![new, id]).map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM vectors WHERE segment_id=?1", [id]).map_err(|e| e.to_string())?;
            changed += 1;
        }
    }
    if changed > 0 {
        set_meta(&tx, "vectors_version", &python_float(now()))?;
    }
    tx.commit().map_err(|e| e.to_string())
}

fn read_meta(con: &Connection) -> Result<HashMap<String, String>, String> {
    con.prepare("SELECT key, value FROM meta")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?.collect())
        .map_err(|e: rusqlite::Error| e.to_string())
}

fn round2(seconds: f64) -> f64 {
    (seconds * 100.0).round() / 100.0
}

/// Threads that read files: all usable CPUs but two (thread_budget in Python).
/// CPU threads indexing may use: the index_threads setting, else all but two (a quarter of them in the background).
fn thread_budget(settings: &Settings, background: bool) -> usize {
    if settings.index_threads > 0 {
        return settings.index_threads;
    }
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    if background { (cpus / 4).max(1) } else { cpus.saturating_sub(2).max(1) }
}

/// True only when Windows says the PC runs on battery; unknown counts as mains power (power.on_battery).
pub fn on_battery() -> bool {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
        let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
        (unsafe { GetSystemPowerStatus(&mut status) }) != 0 && status.ACLineStatus == 0
    }
    #[cfg(not(windows))]
    crate::mac::on_battery()
}

const BUSY_NOTE: &str = "Paused while a full-screen app or a call is on: text is searchable; the rest of indexing waits";
const BATTERY_NOTE: &str = "On battery: text is searchable; the rest of indexing waits for mains power";

/// Brings the index in ``settings``' data folder up to date with its tracked folders (layers 1 and 2).
pub fn update(settings: &Settings, embedder: Option<&Embedder>, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<Summary, String> {
    update_full(settings, embedder, cancel, progress, false, false)
}

/// ``background``: an automatic run (the folder watcher, the catch-up at start): a quarter of the CPUs, and on battery
/// (unless index_on_battery) only names and text are brought up to date; Summary.paused says so.
pub fn update_with(
    settings: &Settings,
    embedder: Option<&Embedder>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    background: bool,
) -> Result<Summary, String> {
    update_full(settings, embedder, cancel, progress, background, false)
}

/// What a complete run depends on besides the files: with any of it changed, the next catch-up looks properly.
fn run_key(settings: &Settings, embedder: Option<&Embedder>) -> String {
    format!(
        "{SCHEMA_VERSION}|{ENRICH_VERSION}|{}|{}|{:?}|{:?}|{}|{}|{}|{}|{}|{}",
        crate::code_syntax::VERSION,
        env!("CARGO_PKG_VERSION"),
        settings.tracked_folders,
        settings.folder_since,
        settings.ocr_enabled,
        settings.video_interval,
        settings.picture_search,
        settings.code_search,
        embedder.is_some(),
        crate::ocr::model_dir(&settings.home).is_some() || settings.native_ocr,
    )
}

/// True when the drives' change journals show that nothing happened in the tracked folders since the last complete
/// run with these settings: the catch-up at start has nothing to do.
pub fn nothing_changed(settings: &Settings, embedder: Option<&Embedder>) -> bool {
    let Ok(con) = Connection::open_with_flags(settings.db_path(), rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE) else { return false };
    let _ = con.busy_timeout(Duration::from_secs(5));
    let Ok(meta) = read_meta(&con) else { return false };
    let roots: Vec<PathBuf> = settings.tracked_folders.iter().map(|f| crate::paths::realpath(f)).collect();
    !roots.is_empty()
        && roots.iter().all(|r| r.is_dir())
        && meta.get("run_key") == Some(&run_key(settings, embedder))
        && meta.get("usn_mark").is_some_and(|mark| crate::usn::unchanged_since(mark, &roots, &[crate::paths::realpath(&settings.home)]))
}

/// Full update entry point. When `force` is true, re-reads document text and re-embeds text passages even if
/// mtime/size match.
pub fn update_full(
    settings: &Settings,
    embedder: Option<&Embedder>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    background: bool,
    force: bool,
) -> Result<Summary, String> {
    if settings.contextual_chunks {
        return Err("AI passage contexts are on: this index is still updated by the Juno app".into());
    }
    let started = Instant::now();
    let mut summary = Summary { threads: thread_budget(settings, background), ocr_device: "off".into(), ..Summary::default() };
    // Past the text layer a run stops when cancelled, or (an automatic run on battery) pauses until mains power.
    let battery = background && !settings.index_on_battery;
    // So does an automatic run while a full-screen game, a presentation or a call is on (asked at most every 2 s).
    let busy_pause = background && settings.game_auto_pause;
    let paused: std::cell::Cell<Option<&'static str>> = std::cell::Cell::new(None);
    let asked: std::cell::Cell<Option<Instant>> = std::cell::Cell::new(None);
    let stopping = || {
        if battery && paused.get().is_none() && on_battery() {
            paused.set(Some("battery"));
        }
        if busy_pause && paused.get().is_none() && asked.get().is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
            asked.set(Some(Instant::now()));
            if crate::win_native::user_busy_reason().is_some() {
                paused.set(Some("busy"));
            }
        }
        cancel.load(Ordering::Relaxed) || paused.get().is_some()
    };
    std::fs::create_dir_all(&settings.home).map_err(|e| e.to_string())?;
    // before anything is looked at: a change during the run counts as after it
    let mark = crate::usn::mark(&settings.tracked_folders.iter().map(|f| crate::paths::realpath(f)).collect::<Vec<_>>());
    let mut con = open(&settings.db_path())?;
    let roots = Roots {
        roots: settings
            .tracked_folders
            .iter()
            .map(|f| {
                let real = dunce::canonicalize(f).unwrap_or_else(|_| f.clone());
                let key = real.to_string_lossy().into_owned();
                (real, key)
            })
            .collect(),
    };
    let tracked_norm: HashSet<String> = roots.roots.iter().map(|(_, k)| norm_root(k)).collect();

    // Files of folders that are no longer tracked leave the index; offline/unmounted tracked folders are preserved.
    let rows: Vec<(String, String)> = con
        .prepare("SELECT path, root FROM files")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default())))?.collect())
        .map_err(|e: rusqlite::Error| e.to_string())?;
    let stale: Vec<String> = rows.into_iter().filter(|(_, root)| !tracked_norm.contains(&norm_root(root))).map(|(p, _)| p).collect();
    delete_files(&mut con, &stale)?;
    summary.removed += stale.len();

    let ocr_on = settings.ocr_enabled;
    let meta = read_meta(&con)?;
    ocr_switch(&mut con, ocr_on, &meta)?;
    let signature = format!("{ENRICH_VERSION}|context:off");
    let reread_documents = meta.get("search_signature").map(|s| s.split('|').next().unwrap_or("")) != Some(ENRICH_VERSION);

    // Layer 1: names. Every new file is findable by its name, in one transaction per folder.
    let mut code_files: Vec<(String, Vec<CodeFile>)> = vec![]; // per folder, for the code layer
    let mut todo: Vec<(String, String, Stat)> = vec![];
    let mut online_paths: HashSet<String> = HashSet::new();
    progress(Progress { phase: "scanning", done: 0, total: 0 });
    // Every folder is listed before any of them changes, so a file moved from one to another is seen as moved.
    let mut listed: HashMap<String, Vec<(String, Stat)>> = HashMap::new();
    for (root, key) in &roots.roots {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if root.is_dir() {
            listed.insert(key.clone(), discover(root));
        }
    }
    let new_file_ids = if cancel.load(Ordering::Relaxed) { HashMap::new() } else { follow_moves(&mut con, &roots, &listed)? };
    for (root, key) in &roots.roots {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if !root.is_dir() {
            summary.warnings.push(format!("{} is missing", root.file_name().map(|n| n.to_string_lossy()).unwrap_or_default()));
            continue;
        }
        let Some(found) = listed.remove(key) else { continue };
        for (p, st) in &found {
            if st.online_only {
                online_paths.insert(p.clone());
            }
        }
        let found_code: Vec<&(String, Stat)> = found.iter().filter(|(p, st)| !st.online_only && code_index::is_code(p)).collect();
        let mut known: HashMap<String, (i64, i64, String)> = con
            .prepare("SELECT path, mtime_ns, size, status FROM files WHERE root=?1")
            .and_then(|mut s| {
                s.query_map([key], |r| {
                    Ok((r.get(0)?, (r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get::<_, Option<i64>>(2)?.unwrap_or(0), r.get::<_, Option<String>>(3)?.unwrap_or_default())))
                })?
                .collect()
            })
            .map_err(|e: rusqlite::Error| e.to_string())?;
        let present: HashSet<&String> = found.iter().map(|(p, _)| p).collect();
        let removed: Vec<String> = known.keys().filter(|p| !present.contains(p)).cloned().collect();
        delete_files(&mut con, &removed)?;

        // "Only new files from now on", always: a file saved or created before that moment is found by its name only,
        // whatever happened before (an index made by an older Juno, a folder switched to "only new" after it was
        // read). Such a file that was read in full goes back to its name only; it is read once it changes.
        let root_key = canonical(root);
        let since = settings.folder_since.iter().find(|(folder, _)| canonical(Path::new(folder)) == root_key).map(|(_, s)| *s);
        let older = |p: &str, st: &Stat| since.is_some_and(|s| st.file_time < s) && extract::unsupported_reason(p).is_none();
        let demoted: Vec<String> = found
            .iter()
            .filter(|(p, st)| older(p, st) && known.get(p).is_some_and(|(_, _, status)| status != "skipped"))
            .map(|(p, _)| p.clone())
            .collect();
        delete_files(&mut con, &demoted)?;
        for path in &demoted {
            known.remove(path);
        }
        summary.demoted += demoted.len();
        let new: Vec<&(String, Stat)> = found.iter().filter(|(p, _)| !known.contains_key(p)).collect();
        let skipped: HashSet<&String> = new.iter().filter(|(p, st)| older(p, st)).map(|(p, _)| p).collect();
        let since = since.filter(|s| meta.get(&format!("since_baseline:{key}")) != Some(&python_float(*s)));

        let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        for (path, st) in &new {
            if let Some(reason) = extract::unsupported_reason(path) {
                files_row(&tx, path, key, st, "unsupported", &reason, 0)?;
                summary.unsupported += 1;
                continue;
            }
            let media = extract::is_media(&suffix(path));
            let passage = name_only(path);
            insert_passage(&tx, path, 0, &passage, &passage.text, &name_terms(path))?;
            if let Some(fid) = new_file_ids.get(path.as_str()) {
                tx.prepare_cached("INSERT OR REPLACE INTO file_ids VALUES(?1,?2)")
                    .and_then(|mut s| s.execute(params![path, fid.as_slice()]))
                    .map_err(|e| e.to_string())?;
            }
            if skipped.contains(path) {
                files_row(&tx, path, key, st, "skipped", SKIPPED_NOTE, 1)?;
                continue;
            }
            let name_only_ok = media || st.online_only;
            files_row(&tx, path, key, st, if name_only_ok { "ok" } else { "pending" }, "", 1)?;
            if name_only_ok {
                summary.add_indexed(path);
            }
        }
        if let Some(since) = since {
            set_meta(&tx, &format!("since_baseline:{key}"), &python_float(since))?;
        }
        tx.commit().map_err(|e| e.to_string())?;

        let waiting: Vec<(String, String, Stat)> = found
            .iter()
            .filter(|(p, st)| !skipped.contains(p) && !older(p, st) && needs_text(p, st, known.get(p), reread_documents, force))
            .map(|(p, st)| (key.clone(), p.clone(), *st))
            .collect();
        let rereads = waiting.iter().filter(|(_, p, _)| known.contains_key(p)).count();
        summary.found += found.len();
        summary.skipped += skipped.len();
        summary.changed += new.len() - skipped.len() + rereads;
        summary.unchanged += found.len() - new.len() + skipped.len() - rereads;
        summary.removed += removed.len();
        todo.extend(waiting);
        if settings.code_search {
            let files = found_code.into_iter().filter(|(p, st)| !skipped.contains(p) && !older(p, st));
            code_files.push((key.clone(), files.map(|(p, st)| CodeFile { path: p.clone(), size: st.size as u64, mtime_ns: st.mtime_ns }).collect()));
        }
        progress(Progress { phase: "names", done: found.len(), total: found.len() });
    }
    if !cancel.load(Ordering::Relaxed) {
        summary.seconds_to_names = Some(round2(started.elapsed().as_secs_f64()));
    }

    // Layer 2: text. Text-like files first, then Office files, then PDFs; smaller files first in each. Files are read
    // on worker threads and written here, in that order, a batch per transaction.
    let order = |path: &str| {
        let s = suffix(path);
        if extract::is_media(&s) {
            0
        } else if extract::TEXT_SUFFIXES.contains(&s.as_str()) {
            1
        } else if extract::OFFICE_SUFFIXES.contains(&s.as_str()) {
            2
        } else if s == ".pdf" {
            3
        } else {
            4
        }
    };
    todo.sort_by_key(|(_, p, st)| (order(p), st.size));
    let total = todo.len();
    progress(Progress { phase: "indexing", done: 0, total });
    let next = AtomicUsize::new(0);
    let abort = AtomicBool::new(false);
    let use_bg = background && settings.eco_qos;
    let written = std::thread::scope(|scope| -> Result<usize, String> {
        let (sender, inbox) = mpsc::sync_channel::<(usize, Read)>(summary.threads * 4);
        for _ in 0..summary.threads {
            let sender = sender.clone();
            let (todo, next, abort) = (&todo, &next, &abort);
            scope.spawn(move || {
                if use_bg {
                    crate::win_native::set_thread_background(true);
                }
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= todo.len() || cancel.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed) {
                        break;
                    }
                    if sender.send((i, read_file(&todo[i].1))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut waiting: BTreeMap<usize, Read> = BTreeMap::new();
        let (mut at, mut batch_started) = (0usize, Instant::now());
        let sql = |con: &Connection, s: &str| con.execute_batch(s).map_err(|e| e.to_string());
        sql(&con, "BEGIN IMMEDIATE")?;
        while let Ok((i, read)) = inbox.recv() {
            waiting.insert(i, read);
            while let Some(read) = waiting.remove(&at) {
                let (root, path, st) = &todo[at];
                if let Err(error) = write(&con, &roots, root, path, st, &read, ocr_on) {
                    abort.store(true, Ordering::Relaxed);
                    drop(inbox); // unblock any worker waiting on a full channel before scope joins
                    let _ = sql(&con, "ROLLBACK");
                    return Err(error);
                }
                match read.status {
                    "ok" => summary.add_indexed(path),
                    "error" => summary.errors += 1,
                    _ => summary.unsupported += 1,
                }
                at += 1;
                if batch_started.elapsed() > Duration::from_millis(500) {
                    // commit what is written: a stopped run keeps it, and search sees it
                    sql(&con, "COMMIT")?;
                    progress(Progress { phase: "indexing", done: at, total });
                    sql(&con, "BEGIN IMMEDIATE")?;
                    batch_started = Instant::now();
                }
            }
        }
        while let Some(read) = waiting.remove(&at) {
            let (root, path, st) = &todo[at];
            if let Err(error) = write(&con, &roots, root, path, st, &read, ocr_on) {
                let _ = sql(&con, "ROLLBACK");
                return Err(error);
            }
            match read.status {
                "ok" => summary.add_indexed(path),
                "error" => summary.errors += 1,
                _ => summary.unsupported += 1,
            }
            at += 1;
        }
        sql(&con, "COMMIT")?;
        Ok(at)
    })?;
    progress(Progress { phase: "indexing", done: written, total });
    if cancel.load(Ordering::Relaxed) {
        summary.warnings.push("Stopped early; finished files were kept".into());
    } else {
        summary.seconds_to_text = Some(round2(started.elapsed().as_secs_f64()));
        if meta.get("search_signature") != Some(&signature) {
            refresh_search_text(&mut con, &roots)?;
        }
    }

    if let Some(embedder) = embedder.filter(|_| !stopping()) {
        if force {
            let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
            tx.execute("DELETE FROM vectors WHERE segment_id NOT IN (SELECT id FROM segments WHERE kind='picture')", [])
                .map_err(|e| e.to_string())?;
            touch_vectors(&tx)?;
            tx.commit().map_err(|e| e.to_string())?;
        }
        summary.embedded += embed_missing(&mut con, embedder, &stopping, progress, &mut summary.warnings)?;
    }
    // Layer 4: OCR of pictures, videos and scanned PDF pages, then vectors for what it read.
    if ocr_on && !stopping() {
        let keys: HashSet<String> = roots.roots.iter().map(|(_, k)| k.clone()).collect();
        if ocr_layer(&mut con, settings, &roots, &keys, &online_paths, use_bg, cancel, &stopping, progress, &mut summary)? {
            if let Some(embedder) = embedder.filter(|_| !stopping()) {
                let mut quiet = |p: Progress| progress(Progress { phase: "reading pictures", ..p });
                summary.embedded += embed_missing(&mut con, embedder, &stopping, &mut quiet, &mut summary.warnings)?;
            }
        }
    }
    // Layer 5: picture vectors.
    if let Some(embedder) = embedder.filter(|_| settings.picture_search && !stopping()) {
        let keys: HashSet<String> = roots.roots.iter().map(|(_, k)| k.clone()).collect();
        picture_layer(&mut con, settings, &keys, &online_paths, embedder, &stopping, progress, &mut summary)?;
    }
    if embedder.is_some() && !stopping() {
        summary.seconds_to_core = Some(round2(started.elapsed().as_secs_f64()));
    }

    // The code layer, for AI tools (search_code). Its own database; off: the database is deleted.
    if !settings.code_search {
        code_index::remove(&settings.code_db_path());
    } else if !stopping() {
        let keys: Vec<String> = roots.roots.iter().map(|(_, k)| k.clone()).collect();
        if let Err(error) = update_code(settings, &code_files, &keys, embedder, &stopping, progress, &mut summary) {
            // the code layer is extra: file search must not suffer for it
            summary.warnings.push(format!("Code search could not be updated: {error}"));
        }
    }

    if let Some(why) = paused.get().filter(|_| !cancel.load(Ordering::Relaxed)) {
        summary.paused = Some(why.into());
        summary.warnings.push(if why == "battery" { BATTERY_NOTE } else { BUSY_NOTE }.into());
    }
    let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    set_meta(&tx, "last_indexed", &chrono::Local::now().format("%Y-%m-%d %H:%M").to_string())?;
    // only a run that finished everything lets the next catch-up be skipped
    let complete = !cancel.load(Ordering::Relaxed) && summary.paused.is_none() && summary.warnings.is_empty() && summary.errors == 0;
    set_meta(&tx, "run_key", &if complete { run_key(settings, embedder) } else { String::new() })?;
    set_meta(&tx, "usn_mark", mark.as_deref().filter(|_| complete).unwrap_or(""))?;
    if !cancel.load(Ordering::Relaxed) {
        set_meta(&tx, "search_signature", &signature)?;
        tx.execute("DELETE FROM media_cache WHERE used_at < ?1", [now() - CACHE_DAYS * 86400.0]).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    let _ = con.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    summary.seconds = round2(started.elapsed().as_secs_f64());
    progress(Progress { phase: "done", done: 1, total: 1 });
    Ok(summary)
}

// ------------------------------------------------------------------ layer 4: OCR

/// How OCR reads: a video's frame interval, and Juno's own models or Windows' built-in reader.
#[derive(Clone, Copy)]
struct OcrHow {
    interval: f64,
    native: bool,
}

impl OcrHow {
    fn version(self) -> &'static str {
        if self.native { OCR_VERSION_WINDOWS } else { OCR_VERSION }
    }
}

/// What a file's OCR was read with (a video also with its frame interval).
fn ocr_signature(path: &str, how: OcrHow) -> String {
    if extract::VIDEO_SUFFIXES.contains(&suffix(path).as_str()) {
        format!("{}|video:{}", how.version(), how.interval as i64)
    } else {
        how.version().to_string()
    }
}

/// OCR queue order: scanned PDFs, lossless pictures (screenshots, scans), photos, then videos.
fn ocr_priority(path: &str) -> u8 {
    let s = suffix(path);
    if s == ".pdf" {
        0
    } else if LOSSLESS.contains(&s.as_str()) {
        1
    } else if extract::IMAGE_SUFFIXES.contains(&s.as_str()) {
        2
    } else {
        3
    }
}

/// SHA-1 of a file's bytes (over 64 MiB: its size and its first and last MiB), as file_hash in Python.
pub fn file_hash(path: &str) -> std::io::Result<String> {
    use sha1::{Digest, Sha1};
    use std::io::{Read as _, Seek, SeekFrom};
    const BIG: u64 = 64 << 20;
    const EDGE: usize = 1 << 20;
    let mut handle = std::fs::File::open(path)?;
    let size = handle.metadata()?.len();
    let mut digest = Sha1::new();
    if size > BIG {
        digest.update(size.to_string().as_bytes());
        let mut buffer = vec![0u8; EDGE];
        handle.read_exact(&mut buffer)?;
        digest.update(&buffer);
        handle.seek(SeekFrom::End(-(EDGE as i64)))?;
        handle.read_exact(&mut buffer)?;
        digest.update(&buffer);
    } else {
        let mut buffer = vec![0u8; 1 << 20];
        loop {
            let n = handle.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
    }
    Ok(digest.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// One worker's read of one file (_OcrRunner._read).
#[derive(Default)]
struct OcrRead {
    path: String,
    stat: Option<(i64, i64)>,
    hash: String,
    /// the media_cache signature to take the result from, when it is cached
    cached: Option<String>,
    cancelled: bool,
    changed: bool,
    error: Option<String>,
    passages: Vec<Passage>,
    seconds: f64,
}

fn mtime_size(path: &str) -> std::io::Result<(i64, i64)> {
    let st = stat_of(&std::fs::metadata(path)?);
    Ok((st.mtime_ns, st.size))
}

/// The media_cache signatures a file's OCR read may be found under, in the order they are tried.
fn ocr_cache_keys(path: &str, how: OcrHow) -> Vec<String> {
    if suffix(path) == ".pdf" {
        vec![format!("{}|{PDF_READER}", how.version()), format!("{}|{PDF_OCR_WITHOUT_TABLES}", how.version())]
    } else {
        vec![ocr_signature(path, how)]
    }
}

fn ocr_read(ocr: &crate::ocr::Ocr, home: &Path, path: &str, how: OcrHow, halt: &AtomicBool, cached: &HashSet<(String, String)>) -> OcrRead {
    let mut result = OcrRead { path: path.to_string(), ..OcrRead::default() };
    if halt.load(Ordering::Relaxed) {
        result.cancelled = true;
        return result;
    }
    let before = match mtime_size(path) {
        Ok(stat) => stat,
        Err(error) => {
            result.error = Some(error.to_string().chars().take(300).collect());
            return result;
        }
    };
    result.stat = Some(before);
    result.hash = match file_hash(path) {
        Ok(hash) => hash,
        Err(error) => {
            result.error = Some(error.to_string().chars().take(300).collect());
            return result;
        }
    };
    if let Some(key) = ocr_cache_keys(path, how).into_iter().find(|k| cached.contains(&(result.hash.clone(), k.clone()))) {
        result.cached = Some(key);
        return result;
    }
    let began = Instant::now();
    match crate::media::ocr_passages(ocr, home, path, how.interval, halt) {
        Ok(passages) => result.passages = passages,
        Err(error) => {
            let text = error.to_string();
            result.error = Some(if text.is_empty() { "Could not read the file".into() } else { text.chars().take(300).collect() });
        }
    }
    result.seconds = began.elapsed().as_secs_f64();
    if halt.load(Ordering::Relaxed) {
        result.cancelled = true; // a video read only in part
    }
    if mtime_size(path).ok() != Some(before) {
        result.changed = true;
    }
    result
}

/// Layer 4: every picture, video and scanned PDF of the tracked folders whose OCR is missing or out of date is read on
/// worker threads and written here as results come in (_queue_ocr, _OcrRunner and _apply_ocr in Python). True when
/// anything was written.
#[allow(clippy::too_many_arguments)]
fn ocr_layer(
    con: &mut Connection,
    settings: &Settings,
    roots: &Roots,
    keys: &HashSet<String>,
    online_paths: &HashSet<String>,
    use_bg: bool,
    cancel: &AtomicBool,
    stopping: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Progress),
    summary: &mut Summary,
) -> Result<bool, String> {
    let ocr = match crate::ocr::Ocr::for_settings(settings, summary.threads) {
        Ok(ocr) => ocr,
        Err(reason) => {
            summary.warnings.push(reason);
            return Ok(false);
        }
    };
    let how = OcrHow { interval: settings.video_interval as f64, native: ocr.is_native() };
    let rows: Vec<(String, String, Option<String>, Option<String>)> = con
        .prepare(
            "SELECT f.path, f.root, l.signature, l.status FROM files f LEFT JOIN layers l ON l.path = f.path AND l.layer = 'ocr' \
             WHERE f.status = 'ok'",
        )
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get(2)?, r.get(3)?)))?.collect())
        .map_err(|e: rusqlite::Error| e.to_string())?;
    let mut jobs: Vec<String> = rows
        .into_iter()
        .filter(|(path, root, signature, status)| {
            if !keys.contains(root) || online_paths.contains(path) {
                return false;
            }
            let s = suffix(path);
            if extract::is_media(&s) {
                status.is_none() || status.as_deref() == Some("pending") || signature.as_deref() != Some(ocr_signature(path, how).as_str())
            } else {
                s == ".pdf" && status.as_deref() == Some("pending")
            }
        })
        .map(|(path, ..)| path)
        .collect();
    if jobs.is_empty() {
        return Ok(false);
    }
    jobs.sort_by_key(|p| ocr_priority(p)); // stable: the rest in the order found
    let cached: HashSet<(String, String)> = con
        .prepare("SELECT hash, signature FROM media_cache WHERE layer='ocr'")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(|e: rusqlite::Error| e.to_string())?;
    summary.ocr_device = ocr.device().into();
    let total = jobs.len();
    let next = AtomicUsize::new(0);
    let halt = AtomicBool::new(false);
    let home = settings.home.clone();
    let mut written = false;
    std::thread::scope(|scope| -> Result<(), String> {
        let (sender, inbox) = mpsc::channel::<OcrRead>();
        for _ in 0..ocr.engine_count().min(total) {
            let sender = sender.clone();
            let (jobs, next, halt, cached, ocr, home) = (&jobs, &next, &halt, &cached, &ocr, &home);
            scope.spawn(move || {
                if use_bg {
                    crate::win_native::set_thread_background(true);
                }
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= jobs.len() || halt.load(Ordering::Relaxed) {
                        break;
                    }
                    if sender.send(ocr_read(ocr, home, &jobs[i], how, halt, cached)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut done = 0;
        progress(Progress { phase: "reading pictures", done, total });
        while let Ok(result) = inbox.recv() {
            if cancel.load(Ordering::Relaxed) || stopping() {
                halt.store(true, Ordering::Relaxed);
            }
            match apply_ocr(con, roots, how, result, summary) {
                Ok(did_write) => written |= did_write,
                Err(error) => {
                    halt.store(true, Ordering::Relaxed);
                    drop(inbox);
                    return Err(error);
                }
            }
            done += 1;
            progress(Progress { phase: "reading pictures", done, total });
        }
        Ok(())
    })?;
    Ok(written)
}

/// Stores one OCR result (_apply_ocr): its text passages replace the file's, its picture vectors stay. Dropped when the
/// file changed since it was read. True when passages were written.
fn apply_ocr(con: &mut Connection, roots: &Roots, how: OcrHow, result: OcrRead, summary: &mut Summary) -> Result<bool, String> {
    let path = result.path.as_str();
    let row: Option<(String, i64, i64, String)> = con
        .query_row("SELECT root, mtime_ns, size, status FROM files WHERE path=?1", [path], |r| {
            Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, Option<i64>>(1)?.unwrap_or(0), r.get::<_, Option<i64>>(2)?.unwrap_or(0), r.get::<_, Option<String>>(3)?.unwrap_or_default()))
        })
        .optional()
        .map_err(|e| e.to_string())?;
    let Some((root, mtime, size, status)) = row else { return Ok(false) };
    let Some(stat) = result.stat.filter(|_| status == "ok" && !result.cancelled) else { return Ok(false) };
    if result.changed || (mtime, size) != stat {
        return Ok(false); // the file changed while it was read: the next update reads it again
    }
    let signature = ocr_signature(path, how);
    let detail: Option<String> = con
        .query_row("SELECT detail FROM layers WHERE path=?1 AND layer='ocr'", [path], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    if let Some(error) = &result.error {
        let layer_status = if is_sharing_violation(error) { "pending" } else { "error" };
        tx.execute("INSERT OR REPLACE INTO layers VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![path, "ocr", signature, layer_status, error, detail, 0.0, now()])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        return Ok(false);
    }
    let pdf = suffix(path) == ".pdf";
    let mut tables = false;
    let mut passages = match &result.cached {
        Some(key) => {
            let payload: Option<Vec<u8>> = tx
                .query_row("SELECT payload FROM media_cache WHERE hash=?1 AND layer='ocr' AND signature=?2", params![result.hash, key], |r| r.get(0))
                .optional()
                .map_err(|e| e.to_string())?;
            let Some(payload) = payload else { return Ok(false) }; // removed meanwhile: the next update reads the file
            tx.execute("UPDATE media_cache SET used_at=?1 WHERE hash=?2 AND layer='ocr' AND signature=?3", params![now(), result.hash, key])
                .map_err(|e| e.to_string())?;
            summary.cache_hits += 1;
            tables = pdf && key.ends_with(PDF_READER);
            cached_passages(&payload)?
        }
        None => {
            let key = ocr_cache_keys(path, how).pop().unwrap_or_default();
            let rows: Vec<Value> = result.passages.iter().map(|p| json!([p.kind, p.text, Value::Object(p.loc.clone())])).collect();
            tx.execute("INSERT OR REPLACE INTO media_cache VALUES(?1,?2,?3,?4,?5)", params![result.hash, "ocr", key, python_json(&Value::Array(rows)).into_bytes(), now()])
                .map_err(|e| e.to_string())?;
            summary.ocr_read += 1;
            result.passages
        }
    };
    let (mut status, mut error) = ("ok", String::new());
    if passages.is_empty() {
        if pdf {
            let has_pictures: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM segments WHERE path=?1 AND kind='picture') OR \
                            EXISTS(SELECT 1 FROM layers WHERE path=?1 AND layer='picture')",
                    [path],
                    |r| r.get(0),
                )
                .unwrap_or(false);
            if has_pictures {
                passages = vec![name_only(path)]; // keep image-only scanned PDF searchable by filename & picture vectors
            } else {
                (status, error) = ("error", "No readable text".to_string());
            }
        } else {
            passages = vec![name_only(path)];
        }
    }
    let st = Stat { mtime_ns: mtime, size, file_time: 0.0, online_only: false };
    write_text_passages(&tx, roots, &root, path, &st, status, &error, &passages)?;
    if tables {
        tx.execute("INSERT OR REPLACE INTO pdf_tables VALUES(?1,?2)", params![path, PDF_READER]).map_err(|e| e.to_string())?;
    }
    let seconds = (result.seconds * 1000.0).round() / 1000.0;
    tx.execute("INSERT OR REPLACE INTO layers VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![path, "ocr", signature, "ok", "", detail, seconds, now()])
        .map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    if pdf && status == "error" {
        summary.errors += 1;
    }
    Ok(true)
}

/// Passages from a media_cache payload: a JSON list of [kind, text, location].
fn cached_passages(payload: &[u8]) -> Result<Vec<Passage>, String> {
    let rows: Vec<Value> = serde_json::from_slice(payload).map_err(|e| e.to_string())?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let row = row.as_array()?;
            Some(Passage { kind: row.first()?.as_str()?.to_string(), text: row.get(1)?.as_str()?.to_string(), loc: row.get(2)?.as_object()?.clone() })
        })
        .collect())
}

/// Replaces a file's text passages (_write with clear=False): its picture vectors and layer rows stay; passages that
/// read the same as before keep their vectors.
#[allow(clippy::too_many_arguments)]
fn write_text_passages(con: &Connection, roots: &Roots, root: &str, path: &str, st: &Stat, status: &str, error: &str, passages: &[Passage]) -> Result<(), String> {
    let mut kept: HashMap<String, (i64, Vec<u8>)> = HashMap::new();
    {
        let mut statement = con
            .prepare_cached(
                "SELECT f.text, v.dim, v.vector FROM segments s JOIN fts f ON f.rowid = s.id \
                 JOIN vectors v ON v.segment_id = s.id WHERE s.path=?1 AND s.kind != 'picture'",
            )
            .map_err(|e| e.to_string())?;
        let rows = statement.query_map([path], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?)))).map_err(|e| e.to_string())?;
        for row in rows.flatten() {
            kept.insert(row.0, row.1);
        }
    }
    let ids = ids_of(con, "SELECT id FROM segments WHERE path=?1 AND kind != 'picture'", path)?;
    for batch in ids.chunks(500) {
        let marks = vec!["?"; batch.len()].join(",");
        for table in ["DELETE FROM fts WHERE rowid", "DELETE FROM vectors WHERE segment_id", "DELETE FROM segments WHERE id"] {
            con.execute(&format!("{table} IN ({marks})"), rusqlite::params_from_iter(batch)).map_err(|e| e.to_string())?;
        }
    }
    touch_vectors(con)?;
    let name = name_terms(path);
    for (order, passage) in passages.iter().enumerate() {
        let text = search_text(roots, path, passage);
        let id = insert_passage(con, path, order as i64, passage, &text, &name)?;
        if let Some((dim, vector)) = kept.get(&text) {
            con.execute("INSERT OR REPLACE INTO vectors VALUES(?1,?2,?3)", params![id, dim, vector]).map_err(|e| e.to_string())?;
        }
    }
    files_row(con, path, root, st, status, error, passages.len())
}

// ------------------------------------------------------------------ layer 5: pictures

pub fn picture_signature() -> String {
    format!("{SIGNATURE}|{PICTURE_VERSION}")
}

type Found = Vec<(serde_json::Map<String, Value>, Vec<f64>)>;

/// media_cache payload for [(location, vector)]: a JSON line, then the float32 vectors (_pack_pictures).
fn pack_pictures(found: &Found) -> Vec<u8> {
    let dim = found.first().map(|(_, v)| v.len()).unwrap_or(0);
    let locations: Vec<Value> = found.iter().map(|(loc, _)| Value::Object(loc.clone())).collect();
    let mut out = python_json(&json!({"locations": locations, "dim": dim})).into_bytes();
    out.push(b'\n');
    for (_, vector) in found {
        out.extend(vector.iter().flat_map(|x| (*x as f32).to_le_bytes()));
    }
    out
}

fn unpack_pictures(blob: &[u8]) -> Option<Found> {
    let split = blob.iter().position(|b| *b == b'\n')?;
    let head: Value = serde_json::from_slice(&blob[..split]).ok()?;
    let dim = head["dim"].as_u64()? as usize;
    let locations = head["locations"].as_array()?;
    let raw = &blob[split + 1..];
    if dim == 0 {
        return if locations.is_empty() && raw.is_empty() { Some(vec![]) } else { None };
    }
    let expected = locations.len().checked_mul(dim)?.checked_mul(4)?;
    if raw.len() != expected {
        return None;
    }
    let numbers: Vec<f64> = raw.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64).collect();
    Some(locations.iter().zip(numbers.chunks_exact(dim)).filter_map(|(loc, v)| Some((loc.as_object()?.clone(), v.to_vec()))).collect())
}

/// Replaces a file's picture vectors with ``found``; caches them under ``digest`` (_store_pictures).
fn store_pictures(con: &mut Connection, path: &str, signature: &str, found: &Found, digest: Option<&str>) -> Result<(), String> {
    let detail: Option<String> = con
        .query_row("SELECT detail FROM layers WHERE path=?1 AND layer='picture'", [path], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?
        .flatten();
    let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
    let old = ids_of(&tx, "SELECT id FROM segments WHERE path=?1 AND kind='picture'", path)?;
    delete_segments(&tx, &old)?;
    for (number, (loc, vector)) in found.iter().enumerate() {
        // stored at unit length, in float32 as numpy does it
        let array: Vec<f32> = vector.iter().map(|x| *x as f32).collect();
        let norm = array.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
        let bytes: Vec<u8> = array.iter().flat_map(|x| (x / norm).to_le_bytes()).collect();
        tx.execute(
            "INSERT INTO segments(path,ord,kind,text,location) VALUES(?1,?2,'picture','',?3)",
            params![path, -2 - number as i64, python_json(&Value::Object(loc.clone()))],
        )
        .map_err(|e| e.to_string())?;
        let id = tx.last_insert_rowid();
        tx.execute("INSERT OR REPLACE INTO vectors VALUES(?1,?2,?3)", params![id, array.len() as i64, bytes]).map_err(|e| e.to_string())?;
    }
    tx.execute("INSERT OR REPLACE INTO layers VALUES(?1,?2,?3,?4,?5,?6,?7,?8)", params![path, "picture", signature, "ok", "", detail, 0, now()])
        .map_err(|e| e.to_string())?;
    if let Some(digest) = digest {
        tx.execute("INSERT OR REPLACE INTO media_cache VALUES(?1,?2,?3,?4,?5)", params![digest, "picture", signature, pack_pictures(found), now()])
            .map_err(|e| e.to_string())?;
    }
    touch_vectors(&tx)?;
    tx.commit().map_err(|e| e.to_string())
}

/// Layer 5: a vector for every picture, up to 8 keyframes per video and each scanned PDF page whose picture layer is
/// missing, pending or from another model (_embed_pictures). A failed batch pauses the layer until the next run.
#[allow(clippy::too_many_arguments)]
fn picture_layer(
    con: &mut Connection,
    settings: &Settings,
    keys: &HashSet<String>,
    online_paths: &HashSet<String>,
    embedder: &Embedder,
    stopping: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Progress),
    summary: &mut Summary,
) -> Result<(), String> {
    let supported = embedder.supports_pictures();
    set_meta(con, "picture_support", &format!("{SIGNATURE}:{}", supported as i32))?;
    if !supported {
        summary.warnings.push("Search by what pictures show is unavailable: the embedding model does not read pictures".into());
        return Ok(());
    }
    let signature = picture_signature();
    let rows: Vec<(String, String, Option<String>, Option<String>, Option<String>)> = con
        .prepare(
            "SELECT f.path, f.root, p.signature, p.status, p.detail FROM files f \
             LEFT JOIN layers p ON p.path = f.path AND p.layer = 'picture' WHERE f.status = 'ok'",
        )
        .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get::<_, Option<String>>(1)?.unwrap_or_default(), r.get(2)?, r.get(3)?, r.get(4)?)))?.collect())
        .map_err(|e: rusqlite::Error| e.to_string())?;
    let mut todo: Vec<(String, Vec<i64>, Option<String>)> = vec![];
    for (path, root, done, status, detail) in rows {
        if !keys.contains(&root) || online_paths.contains(&path) {
            continue;
        }
        let s = suffix(&path);
        let detail = detail.filter(|d| !d.is_empty());
        if !extract::is_media(&s) && !(s == ".pdf" && detail.is_some()) {
            continue;
        }
        if done.as_deref() == Some(signature.as_str()) && status.as_deref() != Some("pending") {
            continue;
        }
        let pages: Vec<i64> = detail
            .as_deref()
            .and_then(|d| serde_json::from_str::<Value>(d).ok())
            .and_then(|v| v["pages"].as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()))
            .unwrap_or_default();
        todo.push((path, pages, detail));
    }
    let total = todo.len();
    let mut pending: Vec<(String, String, Vec<(serde_json::Map<String, Value>, crate::vision::Img)>)> = vec![];
    let mut images = 0usize;
    let flush = |con: &mut Connection, pending: &mut Vec<(String, String, Vec<(serde_json::Map<String, Value>, crate::vision::Img)>)>, summary: &mut Summary| -> Result<bool, String> {
        if pending.is_empty() {
            return Ok(true);
        }
        let batch = std::mem::take(pending);
        let pictures: Vec<crate::vision::Img> = batch.iter().flat_map(|(_, _, frames)| frames.iter().map(|(_, p)| p.clone())).collect();
        let mut vectors = match embedder.embed_pictures(&pictures) {
            Ok(vectors) => vectors.into_iter(),
            Err(error) => {
                summary.warnings.push(format!("Search by what pictures show paused: {error}"));
                return Ok(false);
            }
        };
        for (path, digest, frames) in batch {
            let found: Found = frames.into_iter().map(|(loc, _)| (loc, vectors.next().unwrap_or_default())).collect();
            store_pictures(con, &path, &signature, &found, Some(&digest))?;
            summary.pictures_embedded += found.len();
        }
        Ok(true)
    };
    for (number, (path, pages, detail)) in todo.into_iter().enumerate() {
        if stopping() {
            break;
        }
        progress(Progress { phase: "embedding pictures", done: number, total });
        let read = file_hash(&path).map_err(|e| e.to_string()).and_then(|digest| {
            let stored: Option<Vec<u8>> = con
                .query_row("SELECT payload FROM media_cache WHERE hash=?1 AND layer='picture' AND signature=?2", params![digest, signature], |r| r.get(0))
                .optional()
                .map_err(|e| e.to_string())?;
            Ok((digest, stored))
        });
        let frames = match read {
            Ok((digest, Some(stored))) => {
                if let Some(found) = unpack_pictures(&stored) {
                    store_pictures(con, &path, &signature, &found, None)?;
                    con.execute("UPDATE media_cache SET used_at=?1 WHERE hash=?2 AND layer='picture' AND signature=?3", params![now(), digest, signature])
                        .map_err(|e| e.to_string())?;
                    summary.cache_hits += 1;
                    continue;
                }
                // Corrupt/truncated cache entry: treat as a cache miss and recompute.
                crate::media::picture_frames(&settings.home, &path, &pages, crate::embed::PICTURE_SIDE).map(|f| (digest, f))
            }
            Ok((digest, None)) => crate::media::picture_frames(&settings.home, &path, &pages, crate::embed::PICTURE_SIDE).map(|f| (digest, f)),
            Err(error) => Err(error),
        };
        match frames {
            Ok((digest, frames)) => {
                images += frames.len();
                pending.push((path, digest, frames));
                if images >= crate::embed::PICTURE_BATCH {
                    images = 0;
                    if !flush(con, &mut pending, summary)? {
                        embedder.runtime.release("index", Duration::from_secs(crate::runtime::LINGER_SECONDS));
                        return Ok(());
                    }
                }
            }
            Err(error) => {
                // unreadable now: recorded, tried again when the file changes (or next run for sharing violations)
                let error: String = if error.is_empty() { "Could not read the file".into() } else { error.chars().take(300).collect() };
                let layer_status = if is_sharing_violation(&error) { "pending" } else { "error" };
                con.execute(
                    "INSERT OR REPLACE INTO layers VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![path, "picture", signature, layer_status, error, detail, 0, now()],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    if !stopping() {
        flush(con, &mut pending, summary)?;
    }
    progress(Progress { phase: "embedding pictures", done: total, total });
    embedder.runtime.release("index", Duration::from_secs(crate::runtime::LINGER_SECONDS));
    Ok(())
}

/// The code layer: chunks and keyword rows for changed code files of the scanned folders, files of untracked
/// folders dropped, then vectors for new chunks (Index._update_code).
fn update_code(
    settings: &Settings,
    files: &[(String, Vec<CodeFile>)],
    tracked: &[String],
    embedder: Option<&Embedder>,
    stopping: &dyn Fn() -> bool,
    progress: &mut dyn FnMut(Progress),
    summary: &mut Summary,
) -> Result<(), String> {
    let mut index = CodeIndexWriter::open(&settings.code_db_path())?;
    index.keep_roots(tracked)?;
    let total = files.iter().map(|(_, f)| f.len()).sum();
    progress(Progress { phase: "reading code", done: 0, total });
    for (root, found) in files {
        if stopping() {
            return Ok(());
        }
        index.update_root(root, found, stopping)?;
    }
    summary.code_files = index.files();
    progress(Progress { phase: "reading code", done: total, total });
    if let Some(embedder) = embedder.filter(|_| !stopping()) {
        let result = index.embed_missing(embedder, stopping, &mut |done, count| progress(Progress { phase: "learning code", done, total: count }));
        embedder.runtime.release("index", Duration::from_secs(crate::runtime::LINGER_SECONDS));
        summary.code_embedded = result?;
    }
    Ok(())
}

/// Embeds passages that have no vector yet, in batches; re-embeds everything after a model change (_embed_missing).
/// A small job goes through the search server, a larger one to the index server, which exits a minute after.
fn embed_missing(con: &mut Connection, embedder: &Embedder, stopping: &dyn Fn() -> bool, progress: &mut dyn FnMut(Progress), warnings: &mut Vec<String>) -> Result<usize, String> {
    let signature = crate::index::vector_signature(SIGNATURE);
    let meta = read_meta(con)?;
    let old_sig = meta.get("embed_signature").map(String::as_str);
    if old_sig != Some(signature.as_str()) {
        let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        let old_model = old_sig.and_then(|s| s.split('|').next());
        let new_model = signature.split('|').next();
        if old_model.is_some() && old_model == new_model {
            // Only the text header format changed: preserve picture vectors.
            tx.execute("DELETE FROM vectors WHERE segment_id NOT IN (SELECT id FROM segments WHERE kind='picture')", [])
                .map_err(|e| e.to_string())?;
        } else {
            tx.execute("DELETE FROM vectors", []).map_err(|e| e.to_string())?;
        }
        set_meta(&tx, "embed_signature", &signature)?;
        touch_vectors(&tx)?;
        tx.commit().map_err(|e| e.to_string())?;
    }
    // what keyword search sees too: the passage with its header
    let missing = format!(
        "FROM segments s JOIN fts f ON f.rowid = s.id LEFT JOIN vectors v ON v.segment_id=s.id WHERE v.segment_id IS NULL AND {NOT_SKIPPED}"
    );
    let total: usize = con.query_row(&format!("SELECT count(*) {missing}"), [], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string())? as usize;
    if total == 0 {
        return Ok(0);
    }
    let role = embedder.runtime.role_for_job(total);
    let size = if role == "search" { embedder.runtime.small_job().1 } else { embedder.batch };
    let (mut done, mut last) = (0usize, -1i64);
    let mut page: std::collections::VecDeque<(i64, String, String)> = Default::default();
    let sql = format!("SELECT s.id, s.path, f.text {missing} AND s.id > ?1 ORDER BY s.id LIMIT ?2");
    let result = loop {
        if stopping() {
            break Ok(());
        }
        if page.is_empty() {
            let rows: Vec<(i64, String, String)> = con
                .prepare_cached(&sql)
                .and_then(|mut st| {
                    st.query_map(params![last, size.max(EMBED_PAGE) as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default())))?
                        .collect()
                })
                .map_err(|e: rusqlite::Error| e.to_string())?;
            let Some(end) = rows.last() else { break Ok(()) };
            last = end.0;
            page.extend(rows);
        }
        let batch: Vec<(i64, String, String)> = page.drain(..size.min(page.len())).collect();
        progress(Progress { phase: "embedding", done, total });
        let titles: Vec<String> =
            batch.iter().map(|(_, p, _)| Path::new(p).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()).collect();
        let texts: Vec<String> = batch.iter().map(|(_, _, t)| t.clone()).collect();
        let vectors = match embedder.embed_documents(role, &texts, &titles) {
            Ok(v) => v,
            Err(error) => {
                warnings.push(format!("Search by meaning paused: {error}"));
                break Ok(());
            }
        };
        let tx = con.transaction_with_behavior(TransactionBehavior::Immediate).map_err(|e| e.to_string())?;
        for ((id, _, _), vector) in batch.iter().zip(&vectors) {
            // stored as Python stores it: float32, at unit length in float32
            let mut values: Vec<f32> = vector.iter().map(|x| *x as f32).collect();
            let norm = values.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
            values.iter_mut().for_each(|x| *x /= norm);
            let blob: Vec<u8> = values.iter().flat_map(|x| x.to_le_bytes()).collect();
            tx.prepare_cached("INSERT OR REPLACE INTO vectors VALUES(?1,?2,?3)")
                .and_then(|mut st| st.execute(params![id, values.len() as i64, blob]))
                .map_err(|e| e.to_string())?;
        }
        touch_vectors(&tx)?;
        tx.commit().map_err(|e| e.to_string())?;
        done += batch.len();
    };
    progress(Progress { phase: "embedding", done, total });
    embedder.runtime.release("index", Duration::from_secs(crate::runtime::LINGER_SECONDS));
    result.map(|_: ()| done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native;

    fn run(settings: &Settings) -> Summary {
        update(settings, None, &AtomicBool::new(false), &mut |_| {}).unwrap()
    }

    fn rows(settings: &Settings) -> HashMap<String, i64> {
        let con = Connection::open(settings.db_path()).unwrap();
        let mut s = con.prepare("SELECT path, min(id) FROM segments GROUP BY path").unwrap();
        let found = s.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?))).unwrap();
        found.flatten().map(|(p, id)| (Path::new(&p).file_name().unwrap().to_string_lossy().into_owned(), id)).collect()
    }

    /// A renamed file, one moved to another tracked folder, and one indexed before ids were kept all keep their rows; a
    /// picture is found by its new name only. And what a search may be limited to: a file, several, a folder.
    #[cfg(windows)]
    #[test]
    fn moves_keep_what_was_read_and_scopes_hold() {
        let base = dunce::canonicalize(std::env::temp_dir()).unwrap().join(format!("juno-moves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b, home) = (base.join("a"), base.join("b"), base.join("home"));
        for folder in [a.join("deep"), b.clone(), home.clone()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        for (name, text) in [("one.txt", "penguins march"), ("two.txt", "ferrets dig"), ("old.txt", "otters swim"), ("deep\\in.txt", "penguins sleep")] {
            std::fs::write(a.join(name), text).unwrap();
        }
        std::fs::write(a.join("aardvark.png"), b"not really a picture").unwrap();
        std::fs::write(home.join("settings.json"), json!({"tracked_folders": [a, b], "ocr_enabled": false, "code_search": false}).to_string()).unwrap();
        let settings = Settings::load(&home);
        run(&settings);
        Connection::open(settings.db_path()).unwrap().execute("DELETE FROM file_ids", []).unwrap(); // as 0.2.5 left it
        run(&settings);
        let before = rows(&settings);
        std::fs::rename(a.join("one.txt"), a.join("uno.txt")).unwrap();
        std::fs::rename(a.join("two.txt"), b.join("two.txt")).unwrap();
        std::fs::rename(a.join("old.txt"), b.join("new.txt")).unwrap();
        std::fs::rename(a.join("aardvark.png"), b.join("zebra.png")).unwrap();
        let summary = run(&settings);
        assert_eq!((summary.indexed, summary.removed), (0, 0), "nothing is read again or dropped");
        let after = rows(&settings);
        for (old, new) in [("one.txt", "uno.txt"), ("two.txt", "two.txt"), ("old.txt", "new.txt"), ("aardvark.png", "zebra.png")] {
            assert_eq!(before[old], after[new], "{old} → {new}");
        }
        let index = crate::index::Index::open(&settings).unwrap();
        let find = |query: &str, path: Option<String>| -> Vec<String> {
            let options = crate::index::SearchOptions { path, include_weak: true, ..Default::default() };
            let mut names: Vec<String> = index.search(query, &options, None).unwrap().into_iter().map(|r| r.filename).collect();
            names.sort();
            names.dedup();
            names
        };
        assert!(find("aardvark", None).is_empty());
        assert_eq!(find("zebra", None), ["zebra.png"]);
        let path = |p: PathBuf| p.to_string_lossy().into_owned();
        assert_eq!(find("penguins", None), ["in.txt", "uno.txt"]);
        assert_eq!(find("penguins", Some(path(a.join("deep")).to_uppercase())), ["in.txt"], "a folder, however it is written");
        assert_eq!(find("penguins", Some(path(b.clone()))), Vec::<String>::new());
        assert_eq!(find("penguins ferrets", Some(format!("{}\n{}", path(a.join("uno.txt")), path(b.clone())))), ["two.txt", "uno.txt"]);
        // the journal says whether the next start has anything to do
        if crate::usn::mark(&settings.tracked_folders).is_some() {
            run(&settings);
            assert!(nothing_changed(&settings, None));
            std::fs::write(b.join("more.txt"), "new").unwrap();
            assert!(!nothing_changed(&settings, None));
        }
        drop(index);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn picture_cache_round_trip() {
        let found: Found = vec![
            (json!({"visual": true, "seconds": 2.5}).as_object().unwrap().clone(), vec![0.5, -0.25, 1.0]),
            (json!({"visual": true, "seconds": 7.5}).as_object().unwrap().clone(), vec![0.0, 0.125, -1.0]),
        ];
        let blob = pack_pictures(&found);
        // Python's head: json.dumps({'locations': [...], 'dim': 3}) and a newline
        assert!(blob.starts_with(br#"{"locations": [{"visual": true, "seconds": 2.5}, {"visual": true, "seconds": 7.5}], "dim": 3}"#));
        assert_eq!(blob.len(), blob.iter().position(|b| *b == b'\n').unwrap() + 1 + 6 * 4);
        assert_eq!(unpack_pictures(&blob).unwrap(), found);
        assert_eq!(unpack_pictures(&pack_pictures(&vec![])).unwrap(), vec![]);
        assert_eq!(picture_signature(), "ollama:embeddinggemma-2:prompt-v1|picture-v2:512");
    }

    #[test]
    fn names_and_secrets() {
        assert_eq!(name_terms(native(r"C:\a\Q3_budget-final.xlsx")), "Q3 budget final xlsx");
        assert_eq!(name_terms(native(r"C:\a\_x.txt")), " x txt");
        assert!(looks_secret("id_rsa"));
        assert!(looks_secret(".env.local"));
        assert!(looks_secret("server.pem"));
        assert!(looks_secret("my_api-key.txt"));
        assert!(!looks_secret("budget.xlsx"));
    }

    /// "Only new files" holds always: a file from before that moment that was read in full (an older index, a folder
    /// switched to "only new" later) goes back to its name only; a file saved after it is read.
    #[test]
    fn only_new_files_always() {
        let base = std::env::temp_dir().join(format!("juno-only-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (home, folder) = (base.join("home"), base.join("files"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("old.txt"), "an old note about pelicans").unwrap();
        let mut settings = Settings::load(&home);
        settings.tracked_folders = vec![folder.clone()];
        settings.embed_enabled = false;
        settings.code_search = false;
        let cancel = AtomicBool::new(false);
        let status = |settings: &Settings, name: &str| -> (String, i64) {
            let con = open(&settings.db_path()).unwrap();
            con.query_row("SELECT status, passages FROM files WHERE path LIKE ?1", [format!("%{name}")], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap_or_else(|_| panic!("{name} not indexed"))
        };
        // everything included: the old file is read in full
        update(&settings, None, &cancel, &mut |_| {}).unwrap();
        assert_eq!(status(&settings, "old.txt").0, "ok");
        // then "only new files from now on": the old file goes back to its name only, on every later scan too
        std::thread::sleep(Duration::from_millis(50));
        settings.folder_since = vec![(folder.to_string_lossy().into_owned(), now())];
        std::thread::sleep(Duration::from_millis(50));
        std::fs::write(folder.join("new.txt"), "a new note about herons").unwrap();
        let summary = update(&settings, None, &cancel, &mut |_| {}).unwrap();
        assert_eq!(summary.demoted, 1);
        assert_eq!(status(&settings, "old.txt"), ("skipped".into(), 1));
        assert_eq!(status(&settings, "new.txt").0, "ok");
        let summary = update(&settings, None, &cancel, &mut |_| {}).unwrap();
        assert_eq!((summary.demoted, summary.changed), (0, 0));
        assert_eq!(status(&settings, "old.txt").0, "skipped");
        let _ = std::fs::remove_dir_all(&base);
    }
}
