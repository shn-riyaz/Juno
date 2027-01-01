//! Bookmarks and sticky notes, in the search bar beside the files. Off unless Settings' ``personal_sources`` is on, kept
//! in memory.sqlite with the clipboard memories, and never given to AI tools.
//!
//! Chrome, Edge and Brave keep bookmarks in a JSON file per profile; Microsoft Sticky Notes keeps its notes in
//! plum.sqlite. Both are only read, never written.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// One bookmark or note.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// bookmark | note
    pub kind: &'static str,
    pub text: String,
    /// the browser, or Sticky Notes
    pub source: String,
    /// a bookmark's address
    pub link: String,
}

const MAX_ITEMS: usize = 5000;

fn local() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
}

fn bookmark_files(local: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut found = vec![];
    for (name, folder) in [
        ("Chrome", r"Google\Chrome\User Data"),
        ("Edge", r"Microsoft\Edge\User Data"),
        ("Brave", r"BraveSoftware\Brave-Browser\User Data"),
    ] {
        for entry in std::fs::read_dir(local.join(folder)).into_iter().flatten().flatten() {
            let profile = entry.file_name().to_string_lossy().into_owned();
            let file = entry.path().join("Bookmarks");
            if (profile == "Default" || profile.starts_with("Profile ")) && file.is_file() {
                found.push((name, file));
            }
        }
    }
    found
}

/// Every web address in a browser's bookmark tree, with its title and folder.
fn bookmarks(json: &str, browser: &str) -> Vec<Item> {
    fn walk(node: &Value, folder: &str, browser: &str, depth: usize, out: &mut Vec<Item>) {
        let name = node["name"].as_str().unwrap_or("").trim();
        if let Some(link) = node["url"].as_str().filter(|u| u.starts_with("http://") || u.starts_with("https://")) {
            if out.len() < MAX_ITEMS {
                let title = if name.is_empty() { link } else { name };
                let text = [title, folder, link].iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join("\n");
                out.push(Item { kind: "bookmark", text, source: browser.into(), link: link.into() });
            }
        }
        if depth < 30 {
            for child in node["children"].as_array().into_iter().flatten() {
                walk(child, name, browser, depth + 1, out);
            }
        }
    }
    let mut out = vec![];
    if let Ok(tree) = serde_json::from_str::<Value>(json) {
        for root in tree["roots"].as_object().into_iter().flat_map(|r| r.values()) {
            for child in root["children"].as_array().into_iter().flatten() {
                walk(child, "", browser, 0, &mut out);
            }
        }
    }
    out
}

/// A note's words: each line in plum.sqlite starts with an id ("\id=3f2a… "), and carries a few formatting marks.
fn note_text(stored: &str) -> String {
    let ids = regex::Regex::new(r"(?m)^\\id=[0-9a-fA-F-]+ ?").expect("a fixed pattern");
    let marks = regex::Regex::new(r"\\(?:b0?|i0?|ul0?|strike0?|lang\d*)\b ?").expect("a fixed pattern");
    marks.replace_all(&ids.replace_all(stored, ""), "").trim().to_string()
}

fn notes(db: &Path) -> Vec<Item> {
    // a copy: Sticky Notes may be writing, and its newest notes are in the -wal file beside it
    let folder = std::env::temp_dir().join(format!("juno-notes-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
    let read = || -> Option<Vec<Item>> {
        std::fs::create_dir_all(&folder).ok()?;
        for suffix in ["", "-wal"] {
            let from = PathBuf::from(format!("{}{suffix}", db.display()));
            if from.is_file() {
                std::fs::copy(&from, folder.join(format!("plum.sqlite{suffix}"))).ok()?;
            }
        }
        let con = rusqlite::Connection::open(folder.join("plum.sqlite")).ok()?;
        let mut statement = con.prepare("SELECT Text FROM Note WHERE Text IS NOT NULL AND DeletedAt IS NULL").or_else(|_| con.prepare("SELECT Text FROM Note WHERE Text IS NOT NULL")).ok()?;
        let rows = statement.query_map([], |r| r.get::<_, String>(0)).ok()?;
        Some(
            rows.flatten()
                .map(|t| note_text(&t))
                .filter(|t| !t.is_empty())
                .map(|text| Item { kind: "note", text, source: "Sticky Notes".into(), link: String::new() })
                .collect(),
        )
    };
    let found = read().unwrap_or_default();
    let _ = std::fs::remove_dir_all(&folder);
    found
}

/// Everything there is now, without what looks like a password or key.
pub fn collect() -> Vec<Item> {
    let Some(local) = local() else { return vec![] };
    let mut items: Vec<Item> = vec![];
    for (browser, file) in bookmark_files(&local) {
        items.extend(bookmarks(&std::fs::read_to_string(file).unwrap_or_default(), browser));
    }
    let db = local.join(r"Packages\Microsoft.MicrosoftStickyNotes_8wekyb3d8bbwe\LocalState\plum.sqlite");
    if db.is_file() {
        items.extend(notes(&db));
    }
    items.retain(|i| !crate::clip_memory::looks_like_secret(&i.text));
    items.truncate(MAX_ITEMS);
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bookmarks_of_every_folder() {
        let json = r#"{"roots": {"bookmark_bar": {"name": "Bar", "children": [
            {"name": "Tax guide", "url": "https://tax.example/guide", "type": "url"},
            {"name": "Work", "children": [{"name": "", "url": "http://wiki.example/"}, {"name": "Run", "url": "javascript:alert(1)"}]}]},
            "other": {"children": []}}}"#;
        let found = bookmarks(json, "Edge");
        assert_eq!(found.iter().map(|i| i.text.as_str()).collect::<Vec<_>>(), ["Tax guide\nhttps://tax.example/guide", "http://wiki.example/\nWork\nhttp://wiki.example/"]);
        assert_eq!(found[0].link, "https://tax.example/guide");
        assert!(bookmarks("not json", "Edge").is_empty());
    }

    #[test]
    fn notes_without_their_marks() {
        let folder = std::env::temp_dir().join(format!("juno-plum-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let db = folder.join("plum.sqlite");
        let _ = std::fs::remove_file(&db);
        let con = rusqlite::Connection::open(&db).unwrap();
        con.execute_batch("CREATE TABLE Note(Text TEXT, DeletedAt INTEGER); INSERT INTO Note VALUES('\\id=ab12-3 \\b Buy\\b0  milk\n\\id=ab12-4 and eggs', NULL), ('\\id=1 gone', 5), ('', NULL);").unwrap();
        drop(con);
        let found = notes(&db);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].text.split_whitespace().collect::<Vec<_>>().join(" "), "Buy milk and eggs");
        let _ = std::fs::remove_dir_all(&folder);
    }
}
