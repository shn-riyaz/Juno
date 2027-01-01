//! The index file (index.sqlite, schema version 3, shared with the Python app) and keyword search over it.
//! A port of Index.search, _keyword, _phrases, _semantic, _matrix, _fuse, _rows and _place in juno/index.py: keyword
//! and meaning matches fused by reciprocal rank.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::embed::{QueryVectors, CONFIDENT_PICTURE_SIMILARITY, MIN_SIMILARITY};
use crate::location::location_label;
pub use crate::paths::canonical;
use crate::paths::{normcase, realpath};
use crate::settings::Settings;
use crate::text::{is_confident, snippet, tokens, variants, QueryProfile};

pub const RRF_K: f64 = 60.0;
/// Per identifier a passage contains exactly; fused RRF scores stay below 2 / RRF_K.
pub const PHRASE_BOOST: f64 = 1.0;
/// Meaning matches must be this close to the best one (EmbeddingGemma cosine).
pub const SEMANTIC_BAND: f64 = 0.06;
/// What the vectors were made with: the model's vector space and the search text's header format.
pub fn vector_signature(model: &str) -> String {
    format!("{model}|{}", crate::indexer::ENRICH_VERSION)
}
const SEARCH_SQL: &str = "SELECT rowid, bm25(fts, 1.0, 2.5) FROM fts WHERE fts MATCH ?1 ORDER BY bm25(fts, 1.0, 2.5) LIMIT ?2";
const SCOPED_SQL: &str = "SELECT rowid, bm25(fts, 1.0, 2.5) FROM fts WHERE fts MATCH ?1 AND rowid IN (SELECT value FROM json_each(?3)) \
                          ORDER BY bm25(fts, 1.0, 2.5) LIMIT ?2";

/// The passages of one file a chat about it searches (as JSON for SQL, and as a set).
pub struct Scope {
    json: String,
    ids: std::collections::HashSet<i64>,
}

/// A passage that may answer a question (retrieve in Python): its fused score and where it is.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub segment_id: i64,
    pub path: String,
    pub ord: i64,
    pub kind: String,
    pub text: String,
    pub loc: Map<String, Value>,
    pub header: String,
    pub score: f64,
    pub relevance: f64,
}

/// A passage next to another one of the same file.
#[derive(Debug, Clone)]
pub struct Neighbour {
    pub segment_id: i64,
    pub ord: i64,
    pub kind: String,
    pub text: String,
    pub loc: Map<String, Value>,
}

fn parse_loc(text: Option<String>) -> Map<String, Value> {
    text.and_then(|l| serde_json::from_str::<Value>(&l).ok()).and_then(|v| v.as_object().cloned()).unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct SearchOptions {
    pub limit: usize,
    pub per_file: usize,
    pub include_weak: bool,
    /// Only passages of these files and folders (one path, or several separated by newlines).
    pub path: Option<String>,
    /// Only files with these suffixes ('.pdf'); from extract::kind_suffixes.
    pub suffixes: Option<HashSet<String>>,
    /// Only files changed at or after / before these times (nanoseconds since 1970, as files.mtime_ns).
    pub modified_after: Option<f64>,
    pub modified_before: Option<f64>,
}

/// The files and folders a scope names (see Index::scope).
pub fn scope_parts(scope: &str) -> impl Iterator<Item = &str> {
    scope.split('\n').map(str::trim).filter(|p| !p.is_empty())
}

/// True when ``scope`` is exactly one file (or something that is not a folder on disk).
pub fn is_single_file(scope: &str) -> bool {
    let mut parts = scope_parts(scope);
    matches!((parts.next(), parts.next()), (Some(p), None) if !Path::new(p).is_dir())
}

/// A scope in words: 'report.pdf', 'Invoices folder', '5 files'.
pub fn scope_label(scope: &str) -> String {
    let parts: Vec<&str> = scope_parts(scope).collect();
    let name = |p: &str| Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string());
    match parts.as_slice() {
        [] => String::new(),
        [one] if Path::new(one).is_dir() => format!("{} folder", name(one)),
        [one] => name(one),
        many if many.iter().all(|p| Path::new(p).is_dir()) => format!("{} folders", many.len()),
        many if many.iter().any(|p| Path::new(p).is_dir()) => format!("{} items", many.len()),
        many => format!("{} files", many.len()),
    }
}

impl Default for SearchOptions {
    fn default() -> Self {
        SearchOptions { limit: 10, per_file: 2, include_weak: false, path: None, suffixes: None, modified_after: None, modified_before: None }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    pub segment_id: i64,
    pub path: String,
    pub filename: String,
    pub folder: String,
    pub kind: String,
    pub file_type: String,
    pub location: String,
    pub snippet: String,
    pub score: f64,
    pub keyword_rank: Option<usize>,
    pub semantic_rank: Option<usize>,
    pub semantic_similarity: Option<f64>,
    pub size: i64,
    pub modified: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub weak: bool,
    /// On the first result: why meaning search was left out ("catching up", "unavailable").
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// The passage's place in its file (page, line, slide, …), as stored, merged into the result as Python does.
    #[serde(flatten)]
    pub loc: Map<String, Value>,
}

#[derive(Debug, Clone, Default)]
struct Fused {
    score: f64,
    keyword_rank: Option<usize>,
    semantic_rank: Option<usize>,
    semantic_score: Option<f64>,
}

/// Every stored vector scalar-quantized to int8 (per-row scale = max_abs / 127.0), ~4× less RAM than float32.
pub struct Matrix {
    version: Option<String>,
    ids: Vec<i64>,
    data: Vec<i8>,
    scales: Vec<f32>,
    dim: usize,
    picture: Vec<bool>,
}

/// Vector matrix shared across `Index` instances so multiple readers keep a single copy in memory.
pub type SharedMatrix = Arc<Mutex<Option<Arc<Matrix>>>>;

pub fn new_shared_matrix() -> SharedMatrix {
    Arc::new(Mutex::new(None))
}

struct Row {
    path: String,
    kind: String,
    text: String,
    location: String,
    size: i64,
    mtime_ns: i64,
    seen: String,
}

pub struct Index {
    con: Connection,
    roots: Vec<PathBuf>,
    matrix: SharedMatrix,
}

#[derive(Debug)]
pub enum IndexError {
    Missing(PathBuf),
    Sqlite(rusqlite::Error),
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IndexError::Missing(path) => write!(f, "No index at {} yet: index a folder first", path.display()),
            IndexError::Sqlite(error) => write!(f, "The index could not be read: {error}"),
        }
    }
}

impl std::error::Error for IndexError {}

impl From<rusqlite::Error> for IndexError {
    fn from(error: rusqlite::Error) -> Self {
        IndexError::Sqlite(error)
    }
}

/// The index for a thread that lives as long as the app: it is opened when first needed, and again whenever the tracked
/// folders in settings.json changed. An ``Index`` shows only files under the folders it was opened with, so one kept
/// open hides a folder added later (and still shows one that was removed).
pub struct LiveIndex {
    home: PathBuf,
    shared: SharedMatrix,
    opened: Option<(Index, Vec<PathBuf>)>,
}

impl LiveIndex {
    pub fn new(home: &Path) -> LiveIndex {
        Self::new_shared(home, new_shared_matrix())
    }

    pub fn new_shared(home: &Path, shared: SharedMatrix) -> LiveIndex {
        LiveIndex { home: home.to_path_buf(), shared, opened: None }
    }

    pub fn shared_matrix(&self) -> SharedMatrix {
        Arc::clone(&self.shared)
    }

    pub fn get(&mut self) -> Result<&Index, IndexError> {
        let settings = Settings::load(&self.home);
        if self.opened.as_ref().is_none_or(|(_, folders)| *folders != settings.tracked_folders) {
            self.opened = None;
            self.opened = Some((Index::open_shared(&settings, Arc::clone(&self.shared))?, settings.tracked_folders));
        }
        Ok(&self.opened.as_ref().expect("opened above").0)
    }
}

impl Index {
    /// Opens the index read-only (query_only), next to the Python app, which may be writing it.
    pub fn open(settings: &Settings) -> Result<Index, IndexError> {
        Self::open_shared(settings, new_shared_matrix())
    }

    /// Opens the index reusing `shared` so concurrent/reopened readers share one quantized vector matrix.
    pub fn open_shared(settings: &Settings, shared: SharedMatrix) -> Result<Index, IndexError> {
        let db = settings.db_path();
        if !db.is_file() {
            return Err(IndexError::Missing(db));
        }
        let con = Connection::open_with_flags(&db, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        con.busy_timeout(Duration::from_secs(30))?;
        con.pragma_update(None, "query_only", true)?;
        let roots = settings.tracked_folders.iter().map(|f| realpath(f)).collect();
        Ok(Index { con, roots, matrix: shared })
    }

    /// Schema version recorded in `meta`, if present.
    pub fn schema_version(&self) -> Option<String> {
        self.meta("schema_version")
    }

    /// Count of searchable files (`status='ok'`) per stored `files.root`.
    pub fn folder_file_counts(&self) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        if let Ok(mut st) = self.con.prepare("SELECT root, count(*) FROM files WHERE status='ok' GROUP BY root") {
            if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, Option<String>>(0)?.unwrap_or_default(), r.get::<_, i64>(1)?))) {
                for (root, count) in rows.flatten() {
                    counts.insert(root, count.max(0) as usize);
                }
            }
        }
        counts
    }

    /// Up to 50 files whose indexing failed (`status='error'`), as `(path, error)`.
    pub fn problems(&self) -> Vec<(String, String)> {
        self.con
            .prepare("SELECT path, COALESCE(error, '') FROM files WHERE status='error' LIMIT 50")
            .and_then(|mut st| st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .unwrap_or_default()
    }

    /// True when `path` lies inside one of the tracked folders this index was opened with.
    pub fn is_in_tracked_folder(&self, path: &str) -> bool {
        let lowered = normcase(path);
        let sep = if cfg!(windows) { '\\' } else { '/' };
        self.roots.iter().any(|r| {
            let r = normcase(&r.to_string_lossy());
            let trimmed = r.trim_end_matches(sep);
            if trimmed.is_empty() {
                lowered.starts_with(sep)
            } else {
                lowered == trimmed || lowered.starts_with(&format!("{trimmed}{sep}"))
            }
        })
    }

    /// Files whose text is searchable (the footer's count; status()['files'] in Python).
    pub fn file_count(&self) -> i64 {
        self.con.query_row("SELECT count(*) FROM files WHERE status='ok'", [], |r| r.get(0)).unwrap_or(0)
    }

    /// (root, display folder) of an indexed file, or None when no tracked folder holds it.
    pub fn place(&self, path: &str) -> Option<String> {
        let lowered = normcase(path);
        let sep = if cfg!(windows) { '\\' } else { '/' };
        let root = self.roots.iter().find(|r| {
            let r = normcase(&r.to_string_lossy());
            let trimmed = r.trim_end_matches(sep);
            if trimmed.is_empty() {
                lowered.starts_with(sep)
            } else {
                lowered == trimmed || lowered.starts_with(&format!("{trimmed}{sep}"))
            }
        })?;
        let parent = Path::new(path).parent().unwrap_or(Path::new(""));
        let parent_parts: Vec<Component> = parent.components().collect();
        let root_len = root.components().count();
        let root_label = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| root.to_string_lossy().trim_end_matches(['\\', '/']).to_string());
        let mut parts = vec![root_label];
        if parent_parts.len() > root_len {
            parts.extend(parent_parts[root_len..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned()));
        }
        Some(parts.join(" › "))
    }

    fn ranked(&self, matching: &str, pool: usize, scope: Option<&Scope>) -> Vec<(i64, f64)> {
        let Ok(mut statement) = self.con.prepare_cached(if scope.is_some() { SCOPED_SQL } else { SEARCH_SQL }) else { return vec![] };
        let map = |row: &rusqlite::Row| Ok((row.get::<_, i64>(0)?, -row.get::<_, f64>(1)?));
        let rows = match scope {
            Some(scope) => statement.query_map(params![matching, pool as i64, scope.json], map),
            None => statement.query_map(params![matching, pool as i64], map),
        };
        match rows {
            Ok(rows) => rows.collect::<Result<Vec<_>, _>>().unwrap_or_default(), // a query FTS can't parse: nothing
            Err(_) => vec![],
        }
    }

    /// Whole words (and simple singulars) first; then 3+ letter prefixes so results appear while typing.
    fn keyword(&self, query: &str, pool: usize, scope: Option<&Scope>) -> Vec<(i64, f64)> {
        let toks = tokens(query);
        if toks.is_empty() {
            return vec![];
        }
        let mut forms: Vec<String> = vec![];
        for token in &toks {
            for v in variants(token) {
                if !forms.contains(&v) {
                    forms.push(v);
                }
            }
        }
        let quoted: Vec<String> = forms.iter().map(|v| format!("\"{}\"", v.replace('"', "\"\""))).collect();
        let exact = quoted.join(" OR ");
        let prefix = quoted
            .iter()
            .zip(&forms)
            .filter(|(_, v)| v.chars().count() >= 3)
            .map(|(q, _)| format!("{q}*"))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut ranked = self.ranked(&exact, pool, scope);
        if !prefix.is_empty() && ranked.len() < pool {
            let seen: std::collections::HashSet<i64> = ranked.iter().map(|(id, _)| *id).collect();
            let more: Vec<(i64, f64)> =
                self.ranked(&prefix, pool, scope).into_iter().filter(|(id, _)| !seen.contains(id)).take(pool - ranked.len()).collect();
            ranked.extend(more);
        }
        ranked
    }

    /// For each identifier or date in the query, the passages that contain it as a phrase (its pieces adjacent and in
    /// order, in any of its written forms), best BM25 first.
    fn phrases(&self, profile: &QueryProfile, pool: usize, scope: Option<&Scope>) -> Vec<Vec<(i64, f64)>> {
        let mut lists = vec![];
        for (number, forms) in profile.identifiers.iter().enumerate() {
            let phrases: Vec<String> = forms.iter().map(|f| format!("\"{}\"", f.join(" "))).collect();
            let mut matches = vec![phrases.join(" OR ")];
            if profile.typing == Some(number) {
                // being typed: its last piece may be a prefix; whole matches stay ahead (they are in both lists)
                matches.push(phrases.iter().map(|p| format!("{p} *")).collect::<Vec<_>>().join(" OR "));
            }
            for m in matches {
                lists.push(self.ranked(&m, pool, scope));
            }
        }
        lists
    }

    /// Reciprocal-rank fusion of the keyword and meaning lists: [(segment_id, info)] best first. Each identifier a
    /// passage contains lifts it above every passage that contains fewer. Ties keep the order passages were first met
    /// in (as Python's dict and sort).
    fn fuse(keyword: &[(i64, f64)], semantic: &[(i64, f64)], phrases: &[Vec<(i64, f64)>], semantic_weight: f64) -> Vec<(i64, Fused)> {
        let mut order: Vec<(i64, Fused)> = vec![];
        let mut at: HashMap<i64, usize> = HashMap::new();
        let mut entry = |id: i64, order: &mut Vec<(i64, Fused)>| -> usize {
            *at.entry(id).or_insert_with(|| {
                order.push((id, Fused::default()));
                order.len() - 1
            })
        };
        for (rank, (id, _)) in keyword.iter().enumerate() {
            let i = entry(*id, &mut order);
            order[i].1.score += 1.0 / (RRF_K + rank as f64 + 1.0);
            order[i].1.keyword_rank = Some(rank + 1);
        }
        for (rank, (id, similarity)) in semantic.iter().enumerate() {
            let i = entry(*id, &mut order);
            order[i].1.score += semantic_weight / (RRF_K + rank as f64 + 1.0);
            order[i].1.semantic_rank = Some(rank + 1);
            order[i].1.semantic_score = Some(*similarity);
        }
        for ranked in phrases {
            for (rank, (id, _)) in ranked.iter().enumerate() {
                let i = entry(*id, &mut order);
                order[i].1.score += PHRASE_BOOST + 1.0 / (RRF_K + rank as f64 + 1.0);
            }
        }
        order.sort_by(|a, b| b.1.score.partial_cmp(&a.1.score).unwrap_or(std::cmp::Ordering::Equal));
        order
    }

    fn meta(&self, key: &str) -> Option<String> {
        self.con.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0)).ok()
    }

    /// Loads the stored vectors (int8 quantized) when they changed since the last search (meta's vectors_version).
    fn load_matrix(&self) -> rusqlite::Result<Arc<Matrix>> {
        let version = self.meta("vectors_version");
        {
            let mut guard = self.matrix.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(m) = guard.as_ref().filter(|m| m.version == version) {
                return Ok(Arc::clone(m));
            }
            *guard = None; // let the old matrix go before the new one is built
        }
        let (count, dim, dims): (i64, Option<i64>, i64) =
            self.con.query_row("SELECT count(*), max(dim), count(DISTINCT dim) FROM vectors", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        let dim = dim.unwrap_or(0).max(0) as usize;
        let cap = count.max(0) as usize;
        let mut matrix = Matrix {
            version,
            ids: Vec::with_capacity(cap),
            data: vec![],
            scales: Vec::with_capacity(cap),
            dim,
            picture: Vec::with_capacity(cap),
        };
        if cap > 0 && dims == 1 && dim > 0 {
            matrix.data.reserve(cap * dim);
            let mut row_f32 = Vec::with_capacity(dim);
            let mut statement = self.con.prepare("SELECT v.segment_id, v.vector, s.kind FROM vectors v LEFT JOIN segments s ON s.id = v.segment_id")?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let blob: Vec<u8> = row.get(1)?;
                if blob.len() != dim * 4 {
                    continue;
                }
                row_f32.clear();
                row_f32.extend(blob.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])));
                let max_abs = row_f32.iter().fold(0.0_f32, |m, &x| m.max(x.abs()));
                let scale = if max_abs > 0.0 { max_abs / 127.0 } else { 0.0 };
                let inv_scale = if scale > 0.0 { 1.0 / scale } else { 0.0 };
                for &x in &row_f32 {
                    matrix.data.push((x * inv_scale).round().clamp(-127.0, 127.0) as i8);
                }
                matrix.scales.push(scale);
                matrix.ids.push(row.get(0)?);
                matrix.picture.push(row.get::<_, Option<String>>(2)?.as_deref() == Some("picture"));
            }
        }
        let arc = Arc::new(matrix);
        let mut guard = self.matrix.lock().unwrap_or_else(|e| e.into_inner());
        *guard = Some(Arc::clone(&arc));
        Ok(arc)
    }

    /// Segment IDs matching the active suffix / modified-time filters.
    fn filtered_segment_ids(&self, options: &SearchOptions) -> HashSet<i64> {
        let (after, before) = (options.modified_after, options.modified_before);
        let mut allowed_files = vec![];
        if let Ok(mut st) = self.con.prepare_cached("SELECT path, mtime_ns FROM files") {
            if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<i64>>(1)?.unwrap_or(0)))) {
                for (p, mtime_ns) in rows.flatten() {
                    let suffix = Path::new(&p).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
                    let mtime = mtime_ns as f64;
                    if options.suffixes.as_ref().is_none_or(|s| s.contains(&suffix))
                        && after.is_none_or(|a| mtime >= a)
                        && before.is_none_or(|b| mtime < b)
                    {
                        allowed_files.push(p);
                    }
                }
            }
        }
        let mut ids = HashSet::new();
        for batch in allowed_files.chunks(500) {
            let marks = vec!["?"; batch.len()].join(",");
            let sql = format!("SELECT id FROM segments WHERE path IN ({marks})");
            if let Ok(mut st) = self.con.prepare(&sql) {
                if let Ok(rows) = st.query_map(rusqlite::params_from_iter(batch), |r| r.get::<_, i64>(0)) {
                    ids.extend(rows.flatten());
                }
            }
        }
        ids
    }

    /// Meaning matches [(segment id, similarity)], best first. Text passages and picture vectors each keep the matches
    /// near their own best one (a picture's similarity to a text query runs on its own scale). Also a note when
    /// meaning search had to be left out.
    #[allow(clippy::too_many_arguments)]
    fn semantic(
        &self,
        query: &str,
        pool: usize,
        meaning: Option<&dyn QueryVectors>,
        band: f64,
        scope: Option<&Scope>,
        allowed: Option<&HashSet<i64>>,
        pictures: bool,
    ) -> (Vec<(i64, f64)>, Option<String>) {
        let Some(meaning) = meaning else { return (vec![], None) };
        if self.meta("embed_signature") != Some(vector_signature(&meaning.signature())) {
            return (vec![], Some("Search by meaning is catching up — Rescan to finish.".into()));
        }
        let Ok(matrix) = self.load_matrix() else {
            return (vec![], None);
        };
        if matrix.ids.is_empty() || matrix.dim == 0 {
            return (vec![], None);
        }
        let mut vector = match meaning.query_vector(query) {
            Ok(v) => v,
            Err(error) => return (vec![], Some(format!("Search by meaning unavailable ({error}); showing keyword matches."))),
        };
        if vector.len() != matrix.dim {
            return (vec![], Some("Search by meaning needs a Rescan (the model changed).".into()));
        }
        let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt().max(1e-12);
        vector.iter_mut().for_each(|x| *x /= norm);
        let scores = dot_all(&matrix.data, &matrix.scales, &vector, matrix.dim);
        let mut found: Vec<(i64, f64)> = vec![];
        let groups: &[bool] = if pictures && matrix.picture.iter().any(|p| *p) { &[false, true] } else { &[false] };
        // with a scope or filter mask, only eligible passages compete (and set the bar for "close to the best")
        let inside = |i: usize| {
            scope.is_none_or(|s| s.ids.contains(&matrix.ids[i])) && allowed.is_none_or(|a| a.contains(&matrix.ids[i]))
        };
        for picture in groups {
            let mut order: Vec<usize> = (0..scores.len()).filter(|i| matrix.picture[*i] == *picture && inside(*i)).collect();
            order.sort_by(|a, b| scores[*b].partial_cmp(&scores[*a]).unwrap_or(std::cmp::Ordering::Equal));
            order.truncate(pool);
            let Some(best) = order.first().map(|i| scores[*i] as f64) else { continue };
            // near the best one and above the model's relevance floor: an unrelated query finds nothing
            let floor = MIN_SIMILARITY.max(best - band);
            found.extend(order.iter().filter(|i| scores[**i] as f64 >= floor).map(|i| (matrix.ids[*i], scores[*i] as f64)));
        }
        found.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        (found, None)
    }

    fn rows(&self, ids: &[i64]) -> rusqlite::Result<HashMap<i64, Row>> {
        let mut statement = self.con.prepare_cached(
            "SELECT s.id, s.path, s.kind, s.text, s.location, f.size, f.mtime_ns, x.text, x.name FROM segments s \
             JOIN files f ON f.path = s.path LEFT JOIN fts x ON x.rowid = s.id WHERE s.id IN (SELECT value FROM json_each(?1))",
        )?;
        let ids = serde_json::to_string(ids).unwrap();
        let rows = statement.query_map([ids], |r| {
            let (x_text, x_name): (Option<String>, Option<String>) = (r.get(7)?, r.get(8)?);
            let text: String = r.get::<_, Option<String>>(3)?.unwrap_or_default();
            let seen = [x_text, x_name].into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n");
            Ok((
                r.get::<_, i64>(0)?,
                Row {
                    path: r.get(1)?,
                    kind: r.get(2)?,
                    seen: if seen.is_empty() { text.clone() } else { seen },
                    text,
                    location: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    size: r.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    mtime_ns: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                },
            ))
        })?;
        rows.collect()
    }

    /// Ranked keyword results across the tracked folders: confident matches only, then (with include_weak) the weaker
    /// ones, each file at most ``per_file`` times, ``limit`` in all.
    /// ``meaning``: the model for meaning matches (None: keyword search only).
    pub fn search(&self, query: &str, options: &SearchOptions, meaning: Option<&dyn QueryVectors>) -> Result<Vec<SearchResult>, IndexError> {
        self.search_with_notes(query, options, meaning).map(|(results, _)| results)
    }

    /// Same as `search`, also returning notes even when there are no matching results.
    pub fn search_with_notes(
        &self,
        query: &str,
        options: &SearchOptions,
        meaning: Option<&dyn QueryVectors>,
    ) -> Result<(Vec<SearchResult>, Vec<String>), IndexError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok((vec![], vec![]));
        }
        let limit = options.limit.clamp(1, 50);
        let (after, before) = (options.modified_after, options.modified_before);
        let filtered = options.suffixes.is_some() || after.is_some() || before.is_some();
        let pool = (limit * 4).max(40) * if filtered { 5 } else { 1 }; // a filter drops candidates after ranking: look further down
        let scope = options.path.as_deref().map(|p| self.scope(p));
        let allowed = filtered.then(|| self.filtered_segment_ids(options));
        let profile = QueryProfile::new(query);
        let keyword = self.keyword(query, pool, scope.as_ref());
        let phrases = self.phrases(&profile, pool, scope.as_ref());
        let (semantic, note) = self.semantic(query, pool, meaning, SEMANTIC_BAND, scope.as_ref(), allowed.as_ref(), true);
        let mut ordered = Self::fuse(&keyword, &semantic, &phrases, profile.semantic_weight);
        let ids: Vec<i64> = ordered.iter().map(|(id, _)| *id).collect();
        let rows = self.rows(&ids)?;
        if meaning.is_some() {
            // A picture has no words, so it is never in the keyword list and would always rank below a passage in
            // both lists, however weak. A confident picture match counts for both.
            let mut lifted = false;
            for (id, info) in ordered.iter_mut() {
                if rows.get(id).is_some_and(|r| r.kind == "picture") && info.semantic_score.unwrap_or(0.0) >= CONFIDENT_PICTURE_SIMILARITY {
                    info.score *= 2.0;
                    lifted = true;
                }
            }
            if lifted {
                ordered.sort_by(|a, b| b.1.score.partial_cmp(&a.1.score).unwrap_or(std::cmp::Ordering::Equal));
            }
        }
        let toks = tokens(query);

        let make = |id: i64, info: &Fused, row: &Row, folder: String, weak: bool| -> SearchResult {
            let loc: Map<String, Value> = serde_json::from_str(if row.location.is_empty() { "{}" } else { &row.location })
                .ok()
                .and_then(|v: Value| v.as_object().cloned())
                .unwrap_or_default();
            let path = Path::new(&row.path);
            SearchResult {
                segment_id: id,
                path: row.path.clone(),
                filename: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                folder,
                kind: row.kind.clone(),
                file_type: path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default(),
                location: location_label(&row.kind, &loc),
                snippet: if row.kind == "picture" { String::new() } else { snippet(&row.text, &toks, 240) },
                score: (info.score * 1e5).round() / 1e5,
                keyword_rank: info.keyword_rank,
                semantic_rank: info.semantic_rank,
                semantic_similarity: info.semantic_score.map(|s| (s * 1e4).round() / 1e4),
                size: row.size,
                modified: modified(row.mtime_ns),
                weak,
                notes: vec![],
                loc,
            }
        };

        let mut results = vec![];
        let mut weak = vec![];
        let mut per: HashMap<&str, usize> = HashMap::new();
        for (id, info) in &ordered {
            let Some(row) = rows.get(id) else { continue };
            let Some(folder) = self.place(&row.path) else { continue };
            if filtered {
                let suffix = Path::new(&row.path).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase())).unwrap_or_default();
                let mtime = row.mtime_ns as f64;
                if options.suffixes.as_ref().is_some_and(|s| !s.contains(&suffix))
                    || after.is_some_and(|a| mtime < a)
                    || before.is_some_and(|b| mtime >= b)
                {
                    continue;
                }
            }
            if !is_confident(&profile, &row.seen, &row.kind, info.semantic_score) {
                if options.include_weak {
                    weak.push((*id, info, row, folder));
                }
                continue;
            }
            let count = per.entry(row.path.as_str()).or_insert(0);
            if *count >= options.per_file {
                continue;
            }
            *count += 1;
            results.push(make(*id, info, row, folder, false));
            if results.len() >= limit {
                break;
            }
        }
        for (id, info, row, folder) in weak {
            // weaker matches after every confident one
            if results.len() >= limit {
                break;
            }
            let count = per.entry(row.path.as_str()).or_insert(0);
            if *count >= options.per_file {
                continue;
            }
            *count += 1;
            results.push(make(id, info, row, folder, true));
        }
        let mut notes = vec![];
        if let Some(note) = note {
            if let Some(first) = results.first_mut() {
                first.notes.push(note.clone());
            }
            notes.push(note);
        }
        Ok((results, notes))
    }
}

impl Index {
    /// 'Downloads › Reports' for a file in Downloads\\Reports (the parent folder when no tracked folder holds it).
    pub fn display_folder(&self, path: &str) -> String {
        self.place(path).unwrap_or_else(|| Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default())
    }

    /// Resolve a path to its stored DB `files` row `(path, status, error)` using exact match first, then `normcase`.
    fn resolve_file_row(&self, path: &str) -> Option<(String, String, Option<String>)> {
        if let Ok(Some(row)) = self
            .con
            .prepare_cached("SELECT path, status, error FROM files WHERE path=?1")
            .and_then(|mut s| s.query_row([path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).optional())
        {
            return Some(row);
        }
        let target = canonical(path);
        let mut st = self.con.prepare_cached("SELECT path, status, error FROM files").ok()?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, Option<String>>(2)?))).ok()?;
        let found = rows.filter_map(Result::ok).find(|(p, _, _)| normcase(p) == target);
        found
    }

    /// The passage ids of ``path``: one file, or several files and folders separated by newlines (a newline can't be in
    /// a Windows path). A folder stands for every indexed file below it. Matched the way paths are compared everywhere
    /// else; an exact file match needs no scan.
    pub fn scope(&self, path: &str) -> Scope {
        let mut files: Vec<String> = vec![];
        let mut wanted: Vec<String> = vec![];
        for part in scope_parts(path) {
            let exact = self
                .con
                .prepare_cached("SELECT path FROM files WHERE path=?1")
                .and_then(|mut s| s.query_row([part], |r| r.get::<_, String>(0)).optional());
            match exact {
                Ok(Some(p)) => files.push(p),
                _ => wanted.push(canonical(part)),
            }
        }
        if !wanted.is_empty() {
            let sep = if cfg!(windows) { '\\' } else { '/' };
            let prefixes: Vec<String> = wanted.iter().map(|w| format!("{}{sep}", w.trim_end_matches(sep))).collect();
            let indexed: Vec<String> = self
                .con
                .prepare_cached("SELECT path FROM files")
                .and_then(|mut s| s.query_map([], |r| r.get(0)).and_then(|rows| rows.collect()))
                .unwrap_or_default();
            files.extend(indexed.into_iter().filter(|p| {
                let p = normcase(p);
                wanted.contains(&p) || prefixes.iter().any(|w| p.starts_with(w.as_str()))
            }));
        }
        let mut ids = std::collections::HashSet::new();
        for file in &files {
            if let Ok(mut s) = self.con.prepare_cached("SELECT id FROM segments WHERE path=?1") {
                if let Ok(rows) = s.query_map([file], |r| r.get::<_, i64>(0)) {
                    ids.extend(rows.filter_map(Result::ok));
                }
            }
        }
        let mut listed: Vec<i64> = ids.iter().copied().collect();
        listed.sort_unstable();
        Scope { json: serde_json::to_string(&listed).unwrap(), ids }
    }

    /// The mean of a file's stored vectors (text passages, or its pictures when it has no text): what "find similar"
    /// searches with. None when the file has no vectors yet.
    pub fn file_vector(&self, path: &str) -> Option<Vec<f32>> {
        let ids: Vec<i64> = self.scope(path).ids.into_iter().collect();
        let mut vectors = self.vectors_for(&ids).into_values();
        let mut sum = vectors.next()?;
        for v in vectors.filter(|v| !v.is_empty()) {
            if v.len() == sum.len() {
                sum.iter_mut().zip(&v).for_each(|(a, b)| *a += b);
            }
        }
        let norm = sum.iter().map(|x| x * x).sum::<f32>().sqrt();
        (norm > 0.0).then(|| sum.iter().map(|x| x / norm).collect())
    }

    /// Candidate passages for answering ``query``: keyword and meaning matches, ``pool`` of each, fused by reciprocal
    /// rank to the best ``keep``. No per-file limit; file-name-only entries and pictures are left out.
    pub fn retrieve(
        &self,
        query: &str,
        meaning: Option<&dyn QueryVectors>,
        pool: usize,
        keep: usize,
        path: Option<&str>,
        band: f64,
    ) -> Vec<Candidate> {
        let query = query.trim();
        if query.is_empty() {
            return vec![];
        }
        let scope = path.map(|p| self.scope(p));
        let profile = QueryProfile::new(query);
        let keyword = self.keyword(query, pool, scope.as_ref());
        let (semantic, _) = self.semantic(query, pool, meaning, band, scope.as_ref(), None, false); // answers need text
        let phrases = self.phrases(&profile, pool, scope.as_ref());
        let ordered = Self::fuse(&keyword, &semantic, &phrases, profile.semantic_weight);
        let ids: Vec<i64> = ordered.iter().map(|(id, _)| *id).collect();
        let Ok(mut statement) = self.con.prepare_cached(
            "SELECT s.id, s.path, s.ord, s.kind, s.text, s.location FROM segments s JOIN files f ON f.path = s.path \
             WHERE s.id IN (SELECT value FROM json_each(?1)) AND f.status='ok'",
        ) else {
            return vec![];
        };
        let rows: HashMap<i64, (String, i64, String, String, Option<String>)> = statement
            .query_map([serde_json::to_string(&ids).unwrap()], |r| {
                Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?, r.get::<_, Option<String>>(4)?.unwrap_or_default(), r.get(5)?)))
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default();
        let mut found = vec![];
        for (id, info) in ordered {
            let Some((file, ord, kind, text, location)) = rows.get(&id) else { continue };
            if kind == "file" || kind == "picture" {
                continue;
            }
            if scope.as_ref().is_some_and(|s| !s.ids.contains(&id)) {
                continue;
            }
            let Some(folder) = self.place(file) else { continue };
            let loc = parse_loc(location.clone());
            found.push(Candidate {
                segment_id: id,
                path: file.clone(),
                ord: *ord,
                kind: kind.clone(),
                text: text.clone(),
                header: crate::extract::chunk_header(file, &folder, kind, &loc),
                loc,
                score: info.score,
                relevance: 0.0,
            });
            if found.len() >= keep {
                break;
            }
        }
        found
    }

    /// Passages next to passage ``ord`` of ``path`` (same file, readable text only), in order.
    pub fn neighbours(&self, path: &str, ord: i64, radius: i64) -> Vec<Neighbour> {
        let Ok(mut statement) = self.con.prepare_cached(
            "SELECT id, ord, kind, text, location FROM segments WHERE path=?1 AND ord BETWEEN ?2 AND ?3 \
             AND ord >= 0 AND kind NOT IN ('file', 'picture') ORDER BY ord",
        ) else {
            return vec![];
        };
        statement
            .query_map(params![path, ord - radius, ord + radius], |r| {
                Ok(Neighbour {
                    segment_id: r.get(0)?,
                    ord: r.get(1)?,
                    kind: r.get(2)?,
                    text: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    loc: parse_loc(r.get(4)?),
                })
            })
            .map(|rows| rows.filter_map(Result::ok).collect())
            .unwrap_or_default()
    }

    /// {segment id: unit vector} for the passages that have one (queries SQLite directly, no full matrix load).
    pub fn vectors_for(&self, ids: &[i64]) -> HashMap<i64, Vec<f32>> {
        let mut out = HashMap::new();
        for batch in ids.chunks(500) {
            let marks = vec!["?"; batch.len()].join(",");
            let sql = format!("SELECT segment_id, vector FROM vectors WHERE segment_id IN ({marks})");
            let Ok(mut statement) = self.con.prepare(&sql) else { continue };
            let Ok(rows) = statement.query_map(rusqlite::params_from_iter(batch), |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))) else {
                continue;
            };
            for (id, blob) in rows.flatten() {
                if blob.len() % 4 != 0 || blob.is_empty() {
                    continue;
                }
                let vec: Vec<f32> = blob.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
                out.insert(id, vec);
            }
        }
        out
    }
}

/// Every quantized row's dot product with ``vector`` (rows of ``dim`` i8 values scaled per row); split over threads
/// for a large index.
fn dot_all(data: &[i8], scales: &[f32], vector: &[f32], dim: usize) -> Vec<f32> {
    let rows = scales.len();
    let mut scores = vec![0f32; rows];
    let dot = |row: &[i8], scale: f32| -> f32 {
        let mut acc = 0.0_f32;
        for (&a, &b) in row.iter().zip(vector) {
            acc += (a as f32) * b;
        }
        acc * scale
    };
    let threads = if rows > 50_000 { std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).min(8) } else { 1 };
    if threads == 1 {
        for ((score, row), &scale) in scores.iter_mut().zip(data.chunks_exact(dim)).zip(scales) {
            *score = dot(row, scale);
        }
        return scores;
    }
    let per = rows.div_ceil(threads);
    std::thread::scope(|scope| {
        for ((out, rows), scale_chunk) in scores.chunks_mut(per).zip(data.chunks(per * dim)).zip(scales.chunks(per)) {
            scope.spawn(move || {
                for ((score, row), &scale) in out.iter_mut().zip(rows.chunks_exact(dim)).zip(scale_chunk) {
                    *score = dot(row, scale);
                }
            });
        }
    });
    scores
}

/// The indexed text of one file from its matching passage on: what the preview shows (read_excerpt in Python).
#[derive(Debug, Clone, Serialize)]
pub struct Excerpt {
    /// None when the file has no text passages (a picture without text).
    pub location: Option<String>,
    pub text: String,
    pub truncated: bool,
}

impl Index {
    pub fn excerpt(&self, path: &str, segment_id: Option<i64>, max_chars: usize) -> Result<Excerpt, String> {
        self.read_excerpt(path, segment_id, None, None, max_chars)
    }

    /// Indexed text of one file, starting at the passage ``segment_id``, the first on ``page`` or the one holding
    /// ``line`` (read_excerpt in Python). Only a file that is still inside a tracked folder.
    pub fn read_excerpt(&self, path: &str, segment_id: Option<i64>, page: Option<i64>, line: Option<i64>, max_chars: usize) -> Result<Excerpt, String> {
        let max_chars = max_chars.clamp(200, 8000);
        let target = canonical(path);
        let sep = if cfg!(windows) { '\\' } else { '/' };
        let inside = self.roots.iter().any(|root| {
            let root = canonical(&root.to_string_lossy());
            target == root || target.starts_with(&format!("{}{sep}", root.trim_end_matches(sep)))
        });
        if !inside {
            return Err("This file is no longer in a tracked folder".into());
        }
        if !realpath(Path::new(path)).is_file() {
            return Err("File not found — it may have been moved or deleted".into());
        }
        let status = self.resolve_file_row(path);
        let db_path = match status {
            None => return Err("This file is not indexed yet.".into()),
            Some((_, ref s, _)) if s == "pending" => return Err("This file is still being indexed — its text is not read yet.".into()),
            Some((_, ref s, error)) if s != "ok" => return Err(error.unwrap_or_else(|| "This file has no searchable text".into())),
            Some((db_path, _, _)) => db_path,
        };
        let mut statement = self
            .con
            .prepare_cached("SELECT id, kind, text, location FROM segments WHERE path=?1 ORDER BY ord")
            .map_err(|e| e.to_string())?;
        let passages: Vec<(i64, String, String, Map<String, Value>)> = statement
            .query_map([&db_path], |r| {
                let loc: Option<String> = r.get(3)?;
                let loc = loc.and_then(|l| serde_json::from_str::<Value>(&l).ok()).and_then(|v| v.as_object().cloned());
                Ok((r.get(0)?, r.get(1)?, r.get::<_, Option<String>>(2)?.unwrap_or_default(), loc.unwrap_or_default()))
            })
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter(|(_, kind, _, _)| kind != "file" && kind != "picture") // just the name / no text
            .collect();
        let number = |loc: &Map<String, Value>, key: &str| loc.get(key).and_then(Value::as_i64);
        let start = passages
            .iter()
            .position(|(id, _, _, loc)| {
                segment_id.is_some_and(|s| s == *id)
                    || page.is_some_and(|p| number(loc, "page") == Some(p))
                    || line.is_some_and(|l| number(loc, "line").unwrap_or(0) <= l && l <= number(loc, "end_line").unwrap_or(0))
            })
            .unwrap_or(0);
        let (mut parts, mut used, mut first, mut last) = (vec![], 0usize, None::<String>, String::new());
        for (_, kind, text, loc) in &passages[start..] {
            if used >= max_chars {
                break;
            }
            let piece: String = text.chars().take(max_chars - used).collect();
            used += piece.chars().count();
            let label = location_label(kind, loc);
            let ocr = loc.get("ocr").and_then(Value::as_bool).unwrap_or(false);
            parts.push(if kind == "video" || kind == "slide" || ocr { format!("[{label}]\n{piece}") } else { piece });
            first.get_or_insert_with(|| label.clone());
            last = label;
        }
        Ok(Excerpt {
            location: first.map(|first| if first == last { first } else { format!("{first} to {last}") }),
            truncated: used >= max_chars || start + parts.len() < passages.len(),
            text: parts.join("\n\n"),
        })
    }
}

/// '%Y-%m-%d %H:%M' in local time, as the Python app shows it.
fn modified(mtime_ns: i64) -> String {
    use chrono::{Local, TimeZone};
    let seconds = mtime_ns.div_euclid(1_000_000_000);
    Local.timestamp_opt(seconds, 0).single().map(|t| t.format("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// A folder added (or removed) while Juno runs counts at once, without a restart.
    #[test]
    fn live_index_follows_the_tracked_folders() {
        let base = std::env::temp_dir().join(format!("juno-live-index-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (home, first, second) = (base.join("home"), base.join("first"), base.join("second"));
        for (folder, text) in [(&first, "a note about pelicans"), (&second, "a note about herons")] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("note.txt"), text).unwrap();
        }
        let track = |folders: &[&PathBuf]| {
            let changes = serde_json::json!({"tracked_folders": folders, "embed_enabled": false, "code_search": false, "ocr_enabled": false});
            crate::settings::save_changes(&home, changes.as_object().unwrap()).unwrap();
            crate::update(&Settings::load(&home), None, &AtomicBool::new(false), &mut |_| {}).unwrap();
        };
        let hits = |index: &Index, query: &str| index.search(query, &SearchOptions::default(), None).unwrap().len();

        let mut live = LiveIndex::new(&home);
        assert!(live.get().is_err(), "nothing is indexed yet");
        track(&[&first]);
        assert_eq!(hits(live.get().unwrap(), "pelicans"), 1);
        let kept = Index::open(&Settings::load(&home)).unwrap();
        track(&[&first, &second]);
        assert_eq!(hits(&kept, "herons"), 0, "an index opened before the folder was added hides it");
        assert_eq!(hits(live.get().unwrap(), "herons"), 1, "the new folder is found");
        let path = live.get().unwrap().search("herons", &SearchOptions::default(), None).unwrap()[0].path.clone();
        assert!(kept.excerpt(&path, None, 500).is_err());
        assert!(live.get().unwrap().excerpt(&path, None, 500).unwrap().text.contains("herons"));
        track(&[&second]);
        assert_eq!(hits(live.get().unwrap(), "pelicans"), 0, "a removed folder is gone");
        drop((live, kept));
        let _ = std::fs::remove_dir_all(&base);
    }
}
