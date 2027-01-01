//! Opt-in semantic clipboard and screenshot memory stored in a separate database (`JUNO_HOME\memory.sqlite`).
//! Strictly honors Windows clipboard privacy flags (`CanIncludeInClipboardHistory == 0`,
//! `ExcludeClipboardContentFromMonitorProcessing`) and filters likely secrets/API keys/private keys.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

const DB_FILE: &str = "memory.sqlite";
const MAX_CLIP_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct MemoryHit {
    pub id: i64,
    pub kind: String,
    pub text: String,
    pub source_app: String,
    pub image_path: Option<String>,
    pub created_at: f64,
    pub score: f64,
}

fn now_epoch() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn encode_vector(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 4);
    for &f in vec {
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

fn decode_vector(blob: &[u8]) -> Vec<f32> {
    blob.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0f64, 0f64, 0f64);
    for (&x, &y) in a.iter().zip(b.iter()) {
        let (x, y) = (x as f64, y as f64);
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        (dot / (na.sqrt() * nb.sqrt())).clamp(-1.0, 1.0)
    }
}

fn open_db(home: &Path) -> Result<Connection, String> {
    std::fs::create_dir_all(home).map_err(|e| e.to_string())?;
    let conn = Connection::open(home.join(DB_FILE)).map_err(|e| e.to_string())?;
    conn.busy_timeout(Duration::from_secs(10)).map_err(|e| e.to_string())?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA secure_delete = ON;
        CREATE TABLE IF NOT EXISTS memories (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL,
            text TEXT NOT NULL,
            source_app TEXT NOT NULL,
            image_path TEXT,
            hash TEXT NOT NULL UNIQUE,
            created_at REAL NOT NULL,
            dim INTEGER NOT NULL DEFAULT 0,
            vector BLOB
        );
        CREATE INDEX IF NOT EXISTS idx_memories_kind_time ON memories(kind, created_at DESC);
        CREATE VIRTUAL TABLE IF NOT EXISTS memory_fts USING fts5(text, content='memories', content_rowid='id');
        CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
            INSERT INTO memory_fts(rowid, text) VALUES (new.id, new.text);
        END;
        CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
            INSERT INTO memory_fts(memory_fts, rowid, text) VALUES('delete', old.id, old.text);
        END;
        CREATE TRIGGER IF NOT EXISTS memories_au AFTER UPDATE OF text ON memories BEGIN
            INSERT INTO memory_fts(memory_fts, rowid, text) VALUES('delete', old.id, old.text);
            INSERT INTO memory_fts(rowid, text) VALUES (new.id, new.text);
        END;
        ",
    )
    .map_err(|e| e.to_string())?;
    Ok(conn)
}

fn open_db_readonly(home: &Path) -> Option<Connection> {
    let path = home.join(DB_FILE);
    if !path.is_file() {
        return None;
    }
    let conn = Connection::open(path).ok()?;
    let _ = conn.busy_timeout(Duration::from_secs(10));
    Some(conn)
}

/// Returns true when text appears to contain a secret, API key, token, or private key block.
pub fn looks_like_secret(text: &str) -> bool {
    static PATTERNS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        [
            r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----",
            r"\bsk-(?:ant-)?[A-Za-z0-9_\-]{20,}",
            r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}",
            r"\bgithub_pat_[A-Za-z0-9_]{20,}",
            r"\bAKIA[0-9A-Z]{16}\b",
            r"\bAIza[0-9A-Za-z_\-]{30,}",
            r"\bxox[bpar]-[A-Za-z0-9\-]{20,}",
            r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
        ]
        .iter()
        .map(|p| Regex::new(p).unwrap())
        .collect()
    });
    PATTERNS.iter().any(|re| re.is_match(text))
}

/// Checks Windows clipboard privacy formats set by password managers (1Password, Bitwarden, KeePass, etc.).
/// Fails closed (returns `true`) if the clipboard cannot be opened.
pub fn is_clipboard_private() -> bool {
    #[cfg(windows)]
    {
        win_clip::is_private()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Reads plain UTF-16 clipboard text along with the foreground app name if privacy guards allow it.
pub fn read_clipboard_text_if_allowed() -> Option<(String, String)> {
    #[cfg(windows)]
    {
        win_clip::read_text_if_allowed()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Records clipboard text (deduped by SHA-256 hash, skipping empty/secret text).
/// Returns `Ok(true)` if a new row was inserted, `Ok(false)` if skipped or deduplicated.
pub fn record_text(
    home: &Path,
    text: &str,
    source_app: &str,
    expire_days: u64,
    vector: Option<&[f32]>,
) -> Result<bool, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CLIP_BYTES || looks_like_secret(trimmed) {
        return Ok(false);
    }
    let conn = open_db(home)?;
    if expire_days > 0 {
        prune_conn(&conn, expire_days);
    }
    let hash = sha256_hex(trimmed.as_bytes());
    let ts = now_epoch();
    let (dim, blob): (i64, Option<Vec<u8>>) = match vector {
        Some(v) if !v.is_empty() => (v.len() as i64, Some(encode_vector(v))),
        _ => (0, None),
    };
    let existing: Option<i64> = conn
        .query_row("SELECT id FROM memories WHERE hash = ?1", params![hash], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(id) = existing {
        if let Some(blob) = blob {
            conn.execute(
                "UPDATE memories SET created_at = ?1, source_app = ?2, dim = ?3, vector = ?4 WHERE id = ?5",
                params![ts, source_app, dim, blob, id],
            )
            .map_err(|e| e.to_string())?;
        } else {
            conn.execute(
                "UPDATE memories SET created_at = ?1, source_app = ?2 WHERE id = ?3",
                params![ts, source_app, id],
            )
            .map_err(|e| e.to_string())?;
        }
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO memories (kind, text, source_app, image_path, hash, created_at, dim, vector) VALUES ('clipboard', ?1, ?2, NULL, ?3, ?4, ?5, ?6)",
        params![trimmed, source_app, hash, ts, dim, blob],
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

/// Records a screenshot and its OCR text (deduped by file SHA-256 hash or path).
pub fn record_screenshot(
    home: &Path,
    path: &Path,
    ocr_text: &str,
    expire_days: u64,
    vector: Option<&[f32]>,
) -> Result<bool, String> {
    let path_str = path.to_string_lossy().into_owned();
    let hash = match std::fs::read(path) {
        Ok(bytes) => sha256_hex(&bytes),
        Err(_) => sha256_hex(path_str.as_bytes()),
    };
    if looks_like_secret(ocr_text) {
        return Ok(false);
    }
    let conn = open_db(home)?;
    if expire_days > 0 {
        prune_conn(&conn, expire_days);
    }
    let ts = now_epoch();
    let (dim, blob): (i64, Option<Vec<u8>>) = match vector {
        Some(v) if !v.is_empty() => (v.len() as i64, Some(encode_vector(v))),
        _ => (0, None),
    };
    let existing: Option<i64> = conn
        .query_row("SELECT id FROM memories WHERE hash = ?1", params![hash], |r| r.get(0))
        .optional()
        .map_err(|e| e.to_string())?;
    let trimmed = ocr_text.trim();
    if let Some(id) = existing {
        conn.execute(
            "UPDATE memories SET text = ?1, image_path = ?2, created_at = ?3, dim = ?4, vector = ?5 WHERE id = ?6",
            params![trimmed, path_str, ts, dim, blob, id],
        )
        .map_err(|e| e.to_string())?;
        return Ok(false);
    }
    conn.execute(
        "INSERT INTO memories (kind, text, source_app, image_path, hash, created_at, dim, vector) VALUES ('screenshot', ?1, 'Screenshot', ?2, ?3, ?4, ?5, ?6)",
        params![trimmed, path_str, hash, ts, dim, blob],
    )
    .map_err(|e| e.to_string())?;
    Ok(true)
}

fn fts_query(query: &str) -> String {
    query
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|t| !t.is_empty())
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

/// Hybrid FTS5 BM25 + vector cosine search over saved clipboard/screenshot memories.
/// Empty queries return the newest entries first.
pub fn search(
    home: &Path,
    kind_filter: Option<&str>,
    query: &str,
    limit: usize,
    query_vec: Option<&[f32]>,
) -> Vec<MemoryHit> {
    if limit == 0 {
        return vec![];
    }
    let Some(conn) = open_db_readonly(home) else {
        return vec![];
    };
    let trimmed = query.trim();
    if trimmed.is_empty() && query_vec.is_none() {
        let sql = if kind_filter.is_some() {
            "SELECT id, kind, text, source_app, image_path, created_at FROM memories WHERE kind = ?1 ORDER BY created_at DESC LIMIT ?2"
        } else {
            "SELECT id, kind, text, source_app, image_path, created_at FROM memories WHERE kind IN ('clipboard', 'screenshot') ORDER BY created_at DESC LIMIT ?1"
        };
        let mut stmt = match conn.prepare(sql) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        let map_row = |r: &rusqlite::Row<'_>| {
            Ok(MemoryHit {
                id: r.get(0)?,
                kind: r.get(1)?,
                text: r.get(2)?,
                source_app: r.get(3)?,
                image_path: r.get(4)?,
                created_at: r.get(5)?,
                score: 1.0,
            })
        };
        let rows = if let Some(kind) = kind_filter {
            stmt.query_map(params![kind, limit as i64], map_row)
        } else {
            stmt.query_map(params![limit as i64], map_row)
        };
        return rows.map(|it| it.flatten().collect()).unwrap_or_default();
    }

    let mut hits: HashMap<i64, (MemoryHit, f64, f64)> = HashMap::new(); // id -> (hit, bm25_norm, cos_norm)

    let match_expr = fts_query(trimmed);
    if !match_expr.is_empty() {
        let sql = if kind_filter.is_some() {
            "SELECT m.id, m.kind, m.text, m.source_app, m.image_path, m.created_at, bm25(memory_fts) \
             FROM memory_fts JOIN memories m ON m.id = memory_fts.rowid \
             WHERE memory_fts MATCH ?1 AND m.kind = ?2 ORDER BY bm25(memory_fts) LIMIT ?3"
        } else {
            "SELECT m.id, m.kind, m.text, m.source_app, m.image_path, m.created_at, bm25(memory_fts) \
             FROM memory_fts JOIN memories m ON m.id = memory_fts.rowid \
             WHERE memory_fts MATCH ?1 AND m.kind IN ('clipboard', 'screenshot') ORDER BY bm25(memory_fts) LIMIT ?2"
        };
        if let Ok(mut stmt) = conn.prepare(sql) {
            let cap = (limit * 4).max(32) as i64;
            let map_row = |r: &rusqlite::Row<'_>| {
                Ok((
                    MemoryHit {
                        id: r.get(0)?,
                        kind: r.get(1)?,
                        text: r.get(2)?,
                        source_app: r.get(3)?,
                        image_path: r.get(4)?,
                        created_at: r.get(5)?,
                        score: 0.0,
                    },
                    r.get::<_, f64>(6)?,
                ))
            };
            let rows = if let Some(kind) = kind_filter {
                stmt.query_map(params![match_expr, kind, cap], map_row)
            } else {
                stmt.query_map(params![match_expr, cap], map_row)
            };
            if let Ok(iter) = rows {
                for (hit, raw_bm) in iter.flatten() {
                    let pos = (-raw_bm).max(0.0);
                    let norm = pos / (1.0 + pos);
                    hits.insert(hit.id, (hit, norm, 0.0));
                }
            }
        }
    }

    if let Some(qvec) = query_vec.filter(|v| !v.is_empty()) {
        let qdim = qvec.len() as i64;
        let sql = if kind_filter.is_some() {
            "SELECT id, kind, text, source_app, image_path, created_at, vector FROM memories WHERE dim = ?1 AND vector IS NOT NULL AND kind = ?2"
        } else {
            "SELECT id, kind, text, source_app, image_path, created_at, vector FROM memories WHERE dim = ?1 AND vector IS NOT NULL AND kind IN ('clipboard', 'screenshot')"
        };
        if let Ok(mut stmt) = conn.prepare(sql) {
            let map_row = |r: &rusqlite::Row<'_>| {
                Ok((
                    MemoryHit {
                        id: r.get(0)?,
                        kind: r.get(1)?,
                        text: r.get(2)?,
                        source_app: r.get(3)?,
                        image_path: r.get(4)?,
                        created_at: r.get(5)?,
                        score: 0.0,
                    },
                    r.get::<_, Vec<u8>>(6)?,
                ))
            };
            let rows = if let Some(kind) = kind_filter {
                stmt.query_map(params![qdim, kind], map_row)
            } else {
                stmt.query_map(params![qdim], map_row)
            };
            if let Ok(iter) = rows {
                for (hit, blob) in iter.flatten() {
                    let sim = cosine(qvec, &decode_vector(&blob)).max(0.0);
                    if sim <= 0.0 {
                        continue;
                    }
                    let entry = hits.entry(hit.id).or_insert((hit, 0.0, 0.0));
                    entry.2 = sim;
                }
            }
        }
    }

    let mut ranked: Vec<MemoryHit> = hits
        .into_values()
        .map(|(mut hit, bm, sim)| {
            hit.score = if bm > 0.0 && sim > 0.0 {
                0.55 * sim + 0.45 * bm
            } else if sim > 0.0 {
                sim
            } else {
                bm
            };
            hit
        })
        .collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.created_at.total_cmp(&a.created_at)));
    ranked.truncate(limit);
    ranked
}

fn prune_conn(conn: &Connection, expire_days: u64) -> usize {
    let cutoff = now_epoch() - (expire_days as f64 * 86_400.0);
    conn.execute("DELETE FROM memories WHERE created_at < ?1 AND kind IN ('clipboard', 'screenshot')", params![cutoff])
        .unwrap_or(0)
}

/// Deletes memories older than `expire_days` and returns the number removed.
pub fn prune_expired(home: &Path, expire_days: u64) -> usize {
    if expire_days == 0 {
        return 0;
    }
    let Some(conn) = open_db_readonly(home) else {
        return 0;
    };
    prune_conn(&conn, expire_days)
}

/// Deletes all saved clipboard and screenshot memories.
pub fn clear_all(home: &Path) -> Result<usize, String> {
    let Some(conn) = open_db_readonly(home) else {
        return Ok(0);
    };
    let _ = conn.pragma_update(None, "secure_delete", true);
    let gone = conn.execute("DELETE FROM memories", []).map_err(|e| e.to_string())?;
    // cleared means gone from the disk too, not only from the list
    let _ = conn.execute_batch("INSERT INTO memory_fts(memory_fts) VALUES('optimize'); VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(gone)
}

/// Returns `(clipboard_count, screenshot_count)`.
pub fn count(home: &Path) -> (usize, usize) {
    let Some(conn) = open_db_readonly(home) else {
        return (0, 0);
    };
    let clip: i64 = conn
        .query_row("SELECT COUNT(*) FROM memories WHERE kind = 'clipboard'", [], |r| r.get(0))
        .unwrap_or(0);
    let shot: i64 = conn
        .query_row("SELECT COUNT(*) FROM memories WHERE kind = 'screenshot'", [], |r| r.get(0))
        .unwrap_or(0);
    (clip.max(0) as usize, shot.max(0) as usize)
}

/// Finds the Windows Screenshots folder (`Pictures\Screenshots`, including OneDrive redirection).
pub fn screenshots_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    {
        use windows::Win32::System::Com::CoTaskMemFree;
        use windows::Win32::UI::Shell::{FOLDERID_Pictures, FOLDERID_Screenshots, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
        for id in [FOLDERID_Screenshots, FOLDERID_Pictures] {
            let path = unsafe {
                match SHGetKnownFolderPath(&id, KF_FLAG_DEFAULT, None) {
                    Ok(text) => {
                        let p = text.to_string().ok().map(PathBuf::from);
                        CoTaskMemFree(Some(text.0 as *const _));
                        p
                    }
                    Err(_) => None,
                }
            };
            if let Some(p) = path {
                if id == FOLDERID_Screenshots {
                    candidates.push(p);
                } else {
                    candidates.push(p.join("Screenshots"));
                }
            }
        }
    }
    if let Some(onedrive) = std::env::var_os("OneDrive").map(PathBuf::from) {
        candidates.push(onedrive.join("Pictures").join("Screenshots"));
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        candidates.push(profile.join("Pictures").join("Screenshots"));
    }
    candidates.into_iter().find(|p| p.is_dir())
}

/// Brings the bookmarks and notes here up to date with ``items`` (all of them): new ones are added, ones that are gone
/// leave. ``vectors`` makes the vectors of new texts. Returns how many were added.
pub fn sync_personal(home: &Path, items: &[crate::personal::Item], vectors: impl Fn(&[String]) -> Option<Vec<Vec<f32>>>) -> Result<usize, String> {
    if items.is_empty() && !home.join(DB_FILE).is_file() {
        return Ok(0);
    }
    let mut conn = open_db(home)?;
    let hashes: Vec<String> = items.iter().map(|i| sha256_hex(format!("{}\n{}\n{}", i.kind, i.source, i.text).as_bytes())).collect();
    let wanted: std::collections::HashSet<&str> = hashes.iter().map(String::as_str).collect();
    let known: Vec<(i64, String)> = conn
        .prepare("SELECT id, hash FROM memories WHERE kind IN ('bookmark', 'note')")
        .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
        .map_err(|e| e.to_string())?;
    let have: std::collections::HashSet<&str> = known.iter().map(|(_, h)| h.as_str()).collect();
    let mut seen = std::collections::HashSet::new();
    let new: Vec<usize> = (0..items.len()).filter(|i| !have.contains(hashes[*i].as_str()) && seen.insert(hashes[*i].as_str())).collect();
    let tx = conn.transaction().map_err(|e| e.to_string())?;
    for (id, _) in known.iter().filter(|(_, h)| !wanted.contains(h.as_str())) {
        tx.execute("DELETE FROM memories WHERE id = ?1", [id]).map_err(|e| e.to_string())?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    for batch in new.chunks(32) {
        let texts: Vec<String> = batch.iter().map(|i| items[*i].text.chars().take(2000).collect()).collect();
        let made = vectors(&texts).filter(|v| v.len() == batch.len());
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for (n, &i) in batch.iter().enumerate() {
            let vector = made.as_ref().map(|m| &m[n]).filter(|v| !v.is_empty());
            let link = Some(&items[i].link).filter(|l| !l.is_empty());
            tx.execute(
                "INSERT OR IGNORE INTO memories (kind, text, source_app, image_path, hash, created_at, dim, vector) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![items[i].kind, items[i].text, items[i].source, link, hashes[i], now_epoch(), vector.map_or(0, |v| v.len() as i64), vector.map(|v| encode_vector(v))],
            )
            .map_err(|e| e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())?;
    }
    Ok(new.len())
}

/// Bookmarks and notes that match ``query``: by its words, or close in meaning.
pub fn search_personal(home: &Path, query: &str, limit: usize, query_vec: Option<&[f32]>) -> Vec<MemoryHit> {
    let words = crate::text::tokens(query);
    let mut hits: Vec<MemoryHit> = ["bookmark", "note"].iter().flat_map(|kind| search(home, Some(kind), query, limit * 4, query_vec)).collect();
    hits.retain(|h| {
        let text = crate::text::casefold(&h.text);
        words.iter().all(|w| text.contains(w.as_str())) || (query_vec.is_some() && h.score >= crate::embed::CONFIDENT_SIMILARITY)
    });
    hits.sort_by(|a, b| b.score.total_cmp(&a.score));
    hits.truncate(limit);
    hits
}

/// Keeps bookmarks and notes up to date while ``personal_sources`` is on (every ten minutes), and forgets them when it
/// is off.
pub fn start_personal_sync(home: PathBuf, runtime: std::sync::Arc<crate::runtime::Runtime>, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let _ = std::thread::Builder::new().name("juno-personal".into()).spawn(move || {
        let (mut was_on, mut last): (Option<bool>, Option<std::time::Instant>) = (None, None);
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            std::thread::sleep(Duration::from_secs(2));
            let settings = crate::settings::Settings::load(&home);
            let on = settings.personal_sources;
            if was_on == Some(on) && (!on || last.is_some_and(|t| t.elapsed() < Duration::from_secs(600))) {
                continue;
            }
            (was_on, last) = (Some(on), Some(std::time::Instant::now()));
            let items = if on { crate::personal::collect() } else { vec![] };
            let embedder = crate::embed::Embedder::from_settings(&settings, runtime.clone()).filter(|e| e.available().is_none());
            let vectors = |texts: &[String]| -> Option<Vec<Vec<f32>>> {
                let made = embedder.as_ref()?.embed_documents("search", texts, &vec![String::new(); texts.len()]).ok()?;
                Some(made.into_iter().map(|v| v.into_iter().map(|x| x as f32).collect()).collect())
            };
            if let Err(error) = sync_personal(&home, &items, vectors) {
                eprintln!("bookmarks and notes: {error}");
            }
        }
    });
}

/// A memory's vector, made as documents' are (a saved text is searched for, it is not a search).
pub fn memory_vector(settings: &crate::settings::Settings, runtime: &std::sync::Arc<crate::runtime::Runtime>, title: &str, text: &str) -> Option<Vec<f32>> {
    let embedder = crate::embed::Embedder::from_settings(settings, runtime.clone()).filter(|e| e.available().is_none())?;
    let text: String = text.chars().take(4000).collect();
    let vector = embedder.embed_documents("search", &[text], &[title.to_string()]).ok()?.into_iter().next()?;
    Some(vector.into_iter().map(|x| x as f32).collect())
}

/// When the newest screenshot was remembered (epoch seconds).
fn last_screenshot(home: &Path) -> Option<f64> {
    open_db_readonly(home)?.query_row("SELECT max(created_at) FROM memories WHERE kind = 'screenshot'", [], |r| r.get::<_, Option<f64>>(0)).ok()?
}

/// Screenshots saved in ``folder`` after ``since`` (epoch seconds), oldest first, as (path, size).
fn new_screenshots(folder: &Path, since: f64, seen: &std::collections::HashSet<PathBuf>) -> Vec<(PathBuf, u64)> {
    let mut found: Vec<(f64, PathBuf, u64)> = vec![];
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        let suffix = crate::extract::suffix(&path.to_string_lossy());
        if !meta.is_file() || seen.contains(&path) || !crate::extract::IMAGE_SUFFIXES.contains(&suffix.as_str()) || crate::paths::is_online_only_cloud(&meta) {
            continue;
        }
        let saved = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0);
        if saved > since {
            found.push((saved, path, meta.len()));
        }
    }
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    found.into_iter().map(|(_, path, size)| (path, size)).collect()
}

/// Watches the Screenshots folder (Win+PrtScn, and Win+Shift+S where Snipping Tool saves its captures, as Windows 11
/// does) while `clip_memory` is on: each new picture's text is read and remembered. Only screenshots taken while it is
/// on. Old memories are dropped here too, so they expire even when nothing new comes in. `stop` ends the thread.
pub fn start_screenshot_watcher(home: PathBuf, runtime: std::sync::Arc<crate::runtime::Runtime>, stop: std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let _ = std::thread::Builder::new().name("juno-screenshots".into()).spawn(move || {
        watch_screenshots(&home, screenshots_dir, Duration::from_millis(1000), &stop, |settings, text| memory_vector(settings, &runtime, "Screenshot", text));
    });
}

fn watch_screenshots(
    home: &Path,
    folder: impl Fn() -> Option<PathBuf>,
    tick: Duration,
    stop: &std::sync::atomic::AtomicBool,
    vector: impl Fn(&crate::settings::Settings, &str) -> Option<Vec<f32>>,
) {
    const IDLE: Duration = Duration::from_secs(60); // then the reader's memory is given back
    let mut since: Option<f64> = last_screenshot(home).filter(|_| enabled(home));
    let mut seen = std::collections::HashSet::new();
    let mut growing: HashMap<PathBuf, u64> = HashMap::new();
    let mut reader: Option<(crate::ocr::Ocr, std::time::Instant)> = None;
    let mut pruned: Option<std::time::Instant> = None;
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        std::thread::sleep(tick);
        if !enabled(home) {
            (since, reader) = (None, None);
            continue;
        }
        let from = *since.get_or_insert_with(now_epoch);
        let settings = crate::settings::Settings::load(home);
        if pruned.is_none_or(|t| t.elapsed() > Duration::from_secs(3600)) {
            pruned = Some(std::time::Instant::now());
            prune_expired(home, settings.clip_expire_days);
        }
        if reader.as_ref().is_some_and(|(_, used)| used.elapsed() > IDLE) {
            reader = None;
        }
        let Some(folder) = folder() else { continue };
        for (path, size) in new_screenshots(&folder, from, &seen) {
            if size == 0 || growing.insert(path.clone(), size) != Some(size) {
                continue; // still being written: next time
            }
            growing.remove(&path);
            seen.insert(path.clone());
            if reader.is_none() {
                // text on a screen is clean: Windows' reader gets it right in a tenth of a second
                let quick = settings.native_ocr && crate::ocr::windows_native_available();
                let ocr = if quick { Ok(crate::ocr::Ocr::windows(4)) } else { crate::ocr::Ocr::for_settings(&settings, 4) };
                reader = ocr.ok().map(|ocr| (ocr, std::time::Instant::now()));
            }
            let Some((ocr, used)) = reader.as_mut() else { continue };
            let Ok(picture) = crate::media::open_picture_rgb(&path) else { continue };
            let text = ocr.read_text(&picture).unwrap_or_default();
            *used = std::time::Instant::now();
            if looks_like_secret(&text) {
                continue;
            }
            let found = (!text.trim().is_empty()).then(|| vector(&settings, &text)).flatten();
            if let Err(error) = record_screenshot(home, &path, &text, settings.clip_expire_days, found.as_deref()) {
                eprintln!("screenshot memory: {error}");
            }
        }
    }
}

/// Returns true if opt-in `clip_memory` is enabled in `home\settings.json` (defaults to `false`).
pub fn enabled(home: &Path) -> bool {
    std::fs::read_to_string(home.join("settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(t.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v.get("clip_memory").and_then(serde_json::Value::as_bool))
        .unwrap_or(false)
}

/// Starts a hidden message-only window (`HWND_MESSAGE`) listening for `WM_CLIPBOARDUPDATE` (`0x031D`).
/// Respects the opt-in `clip_memory` flag in `settings.json` and Windows clipboard privacy markers.
pub fn start_clipboard_listener(home: PathBuf, on_new_text: impl Fn(String, String) + Send + 'static) {
    #[cfg(windows)]
    {
        win_clip::start_listener(home, on_new_text);
    }
    #[cfg(not(windows))]
    {
        let _ = (home, on_new_text);
    }
}

#[cfg(windows)]
mod win_clip {
    use super::*;
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::DataExchange::{
        AddClipboardFormatListener, CloseClipboard, GetClipboardData, IsClipboardFormatAvailable,
        OpenClipboard, RegisterClipboardFormatW,
    };
    use windows_sys::Win32::System::Memory::{GlobalLock, GlobalSize, GlobalUnlock};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
        TranslateMessage, HWND_MESSAGE, MSG, WNDCLASSW,
    };

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut std::ffi::c_void;
    }

    const CF_UNICODETEXT: u32 = 13;
    const WM_CLIPBOARDUPDATE: u32 = 0x031D;

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    fn format_id(name: &str) -> u32 {
        let w = wide(name);
        unsafe { RegisterClipboardFormatW(w.as_ptr()) }
    }

    fn read_dword_format(fmt: u32) -> Option<u32> {
        if fmt == 0 || unsafe { IsClipboardFormatAvailable(fmt) } == 0 {
            return None;
        }
        let h = unsafe { GetClipboardData(fmt) };
        if h.is_null() {
            return None;
        }
        let size = unsafe { GlobalSize(h) };
        if size < 4 {
            return None;
        }
        let ptr = unsafe { GlobalLock(h) };
        if ptr.is_null() {
            return None;
        }
        let val = unsafe { *(ptr as *const u32) };
        unsafe { GlobalUnlock(h) };
        Some(val)
    }

    unsafe fn is_private_open() -> bool {
        let excl = format_id("ExcludeClipboardContentFromMonitorProcessing");
        if excl != 0 && IsClipboardFormatAvailable(excl) != 0 {
            return true;
        }
        let ignore = format_id("Clipboard Viewer Ignore");
        if ignore != 0 && IsClipboardFormatAvailable(ignore) != 0 {
            return true;
        }
        let history = format_id("CanIncludeInClipboardHistory");
        if let Some(0) = read_dword_format(history) {
            return true;
        }
        false
    }

    pub fn is_private() -> bool {
        let opened = unsafe { OpenClipboard(std::ptr::null_mut()) };
        if opened == 0 {
            return true; // fail closed
        }
        let private = unsafe { is_private_open() };
        unsafe { CloseClipboard() };
        private
    }

    pub fn read_text_if_allowed() -> Option<(String, String)> {
        let opened = unsafe { OpenClipboard(std::ptr::null_mut()) };
        if opened == 0 {
            return None;
        }
        let text = (|| -> Option<String> {
            if unsafe { is_private_open() } {
                return None;
            }
            if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT) } == 0 {
                return None;
            }
            let h = unsafe { GetClipboardData(CF_UNICODETEXT) };
            if h.is_null() {
                return None;
            }
            let size = unsafe { GlobalSize(h) };
            if size == 0 || size > MAX_CLIP_BYTES * 2 {
                return None;
            }
            let ptr = unsafe { GlobalLock(h) };
            if ptr.is_null() {
                return None;
            }
            let units = size / 2;
            let slice = unsafe { std::slice::from_raw_parts(ptr as *const u16, units) };
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let s = String::from_utf16_lossy(&slice[..end]);
            unsafe { GlobalUnlock(h) };
            Some(s)
        })();
        unsafe { CloseClipboard() };
        let text = text?;
        let trimmed = text.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_CLIP_BYTES || looks_like_secret(trimmed) {
            return None;
        }
        Some((trimmed.to_string(), crate::win_native::foreground_app_name()))
    }

    struct ListenerState {
        home: PathBuf,
        last_text: String,
        callback: Box<dyn Fn(String, String) + Send>,
    }

    thread_local! {
        static STATE: RefCell<Option<ListenerState>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if msg == WM_CLIPBOARDUPDATE {
            STATE.with(|slot| {
                if let Ok(mut guard) = slot.try_borrow_mut() {
                    if let Some(state) = guard.as_mut() {
                        if enabled(&state.home) {
                            if let Some((text, app)) = read_text_if_allowed() {
                                if text != state.last_text {
                                    state.last_text = text.clone();
                                    (state.callback)(text, app);
                                }
                            }
                        }
                    }
                }
            });
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub fn start_listener(home: PathBuf, on_new_text: impl Fn(String, String) + Send + 'static) {
        let _ = std::thread::Builder::new().name("juno-clip-listener".into()).spawn(move || {
            STATE.with(|slot| {
                *slot.borrow_mut() = Some(ListenerState {
                    home,
                    last_text: String::new(),
                    callback: Box::new(on_new_text),
                });
            });
            let class_name = wide("JunoClipListenerClass");
            let hinstance = unsafe { GetModuleHandleW(std::ptr::null()) };
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name.as_ptr(),
                ..Default::default()
            };
            unsafe {
                let atom = RegisterClassW(&wc);
                if atom == 0 && GetLastError() != 1410 {
                    // 1410 = ERROR_CLASS_ALREADY_EXISTS
                    return;
                }
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    hinstance,
                    std::ptr::null(),
                );
                if hwnd.is_null() {
                    return;
                }
                if AddClipboardFormatListener(hwnd) == 0 {
                    return;
                }
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_home(name: &str) -> PathBuf {
        let mut entropy = [0u8; 6];
        let _ = getrandom::fill(&mut entropy);
        let dir = std::env::temp_dir().join(format!(
            "juno-clip-test-{name}-{}-{:02x}{:02x}{:02x}",
            std::process::id(),
            entropy[0],
            entropy[1],
            entropy[2]
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn secret_filter_works() {
        assert!(looks_like_secret("-----BEGIN OPENSSH PRIVATE KEY-----\nabc"));
        assert!(looks_like_secret("key=sk-1234567890abcdefghijklmnop"));
        assert!(looks_like_secret("token: ghp_1234567890abcdefghij123456"));
        assert!(looks_like_secret("AKIAIOSFODNN7EXAMPLE"));
        assert!(!looks_like_secret("Meeting notes from Tuesday afternoon about budget"));
    }

    #[test]
    fn record_dedupe_search_prune_and_clear() {
        let home = temp_home("crud");
        assert_eq!(count(&home), (0, 0));

        assert!(record_text(&home, "Quarterly revenue review notes", "Code", 30, Some(&[1.0, 0.0, 0.0])).unwrap());
        assert!(!record_text(&home, "Quarterly revenue review notes", "Word", 30, Some(&[1.0, 0.0, 0.0])).unwrap());
        assert!(!record_text(&home, "sk-1234567890abcdefghijklmnop", "Chrome", 30, None).unwrap());
        assert!(record_text(&home, "Rust async runtime notes", "Terminal", 30, Some(&[0.0, 1.0, 0.0])).unwrap());
        assert_eq!(count(&home), (2, 0));

        // Empty query returns newest first
        let all = search(&home, None, "", 10, None);
        assert_eq!(all.len(), 2);
        assert!(all[0].text.contains("Rust async"));

        // FTS5 keyword search
        let kw = search(&home, Some("clipboard"), "revenue", 10, None);
        assert_eq!(kw.len(), 1);
        assert!(kw[0].text.contains("Quarterly"));

        // Hybrid semantic search
        let sem = search(&home, None, "", 10, Some(&[0.99, 0.05, 0.0]));
        assert_eq!(sem.len(), 2);
        assert!(sem[0].text.contains("Quarterly"));

        // Force one row to be old and prune
        let conn = open_db(&home).unwrap();
        conn.execute("UPDATE memories SET created_at = 1000.0 WHERE text LIKE 'Quarterly%'", []).unwrap();
        drop(conn);
        assert_eq!(prune_expired(&home, 7), 1);
        assert_eq!(count(&home), (1, 0));

        // bookmarks and notes: brought up to date as a whole, found by their words, never expired or given out as clips
        let item = |kind: &'static str, text: &str| crate::personal::Item { kind, text: text.into(), source: "Edge".into(), link: if kind == "bookmark" { "https://x.example/".into() } else { String::new() } };
        let both = [item("bookmark", "Tax guide"), item("note", "buy milk"), item("note", "buy milk")];
        assert_eq!(sync_personal(&home, &both, |_| None).unwrap(), 2);
        assert_eq!(sync_personal(&home, &both, |_| None).unwrap(), 0);
        let found = search_personal(&home, "tax", 5, None);
        assert_eq!((found.len(), found[0].image_path.as_deref()), (1, Some("https://x.example/")));
        assert!(search(&home, Some("clipboard"), "tax", 5, None).is_empty() && search(&home, Some("screenshot"), "tax", 5, None).is_empty());
        assert!(search(&home, None, "tax", 5, None).is_empty(), "the Clips list shows clips only");
        sync_personal(&home, &both[1..], |_| None).unwrap();
        assert!(search_personal(&home, "tax", 5, None).is_empty());
        sync_personal(&home, &[], |_| None).unwrap();
        assert!(search_personal(&home, "milk", 5, None).is_empty());

        // a screenshot that shows a key is not kept, one that doesn't is
        let shot = home.join("shot.png");
        std::fs::write(&shot, b"one").unwrap();
        assert!(!record_screenshot(&home, &shot, "token: ghp_1234567890abcdefghij123456", 30, None).unwrap());
        assert_eq!(count(&home), (1, 0));
        assert!(record_screenshot(&home, &shot, "Build failed: missing semicolon", 30, None).unwrap());
        assert_eq!(search(&home, Some("screenshot"), "semicolon", 5, None).len(), 1);
        clear_all(&home).unwrap();
        for name in ["memory.sqlite", "memory.sqlite-wal"] {
            let bytes = std::fs::read(home.join(name)).unwrap_or_default();
            assert!(!bytes.windows(9).any(|w| w == b"semicolon"), "{name} still holds a cleared memory");
        }
        assert!(record_text(&home, "one more", "x", 30, None).unwrap());
        assert_eq!(clear_all(&home).unwrap(), 1);
        assert_eq!(count(&home), (0, 0));
        let _ = std::fs::remove_dir_all(&home);
    }

    /// The watcher on a made-up folder: a picture from before it was switched on is left alone, one saved after is read
    /// and remembered within moments, and nothing is once it is off.
    #[test]
    fn screenshots_are_read_as_they_are_taken() {
        use std::sync::atomic::{AtomicBool, Ordering};
        const PICTURE: &[u8] = include_bytes!("../testdata/screenshot.png");
        let home = temp_home("watch");
        let folder = home.join("Screenshots");
        std::fs::create_dir_all(&folder).unwrap();
        let switch = |on: bool| std::fs::write(home.join("settings.json"), serde_json::json!({"clip_memory": on}).to_string()).unwrap();
        switch(true);
        if !crate::ocr::windows_native_available() && crate::ocr::model_dir(&home).is_none() {
            eprintln!("nothing here reads text in pictures: not tested");
            return;
        }
        std::fs::write(folder.join("before.png"), PICTURE).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (home, folder, stop) = (home.clone(), folder.clone(), stop.clone());
            move || watch_screenshots(&home, || Some(folder.clone()), Duration::from_millis(40), &stop, |_, _| None)
        });
        let wait = |wanted: usize| {
            let started = std::time::Instant::now();
            while count(&home).1 != wanted && started.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(20));
            }
            started.elapsed()
        };
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(count(&home).1, 0, "taken before it was on");
        let mut other = PICTURE.to_vec();
        other.push(0); // a picture of its own
        std::fs::write(folder.join("after.png"), &other).unwrap();
        let took = wait(1);
        let found = search(&home, Some("screenshot"), "semicolon", 5, None);
        assert_eq!(found.len(), 1, "after {took:?}");
        assert!(found[0].image_path.as_deref().is_some_and(|p| p.ends_with("after.png")) && found[0].text.contains("missing"));
        eprintln!("read and remembered in {took:?}");
        switch(false);
        std::thread::sleep(Duration::from_millis(200));
        other.push(0);
        std::fs::write(folder.join("off.png"), &other).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(count(&home).1, 1, "switched off");
        stop.store(true, Ordering::Relaxed);
        thread.join().unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }
}
