//! Juno's core: the index file shared with the Python app, and search over it.
//! See docs/RUST_REWRITE.md for the plan; each module names the Python code it ports.

pub mod ask;
pub mod blocked;
pub mod chats;
pub mod clip_memory;
pub mod connect;
pub mod code_index;
pub mod code_search;
pub mod code_syntax;
pub mod embed;
pub mod extract;
pub mod index;
pub mod indexer;
pub mod pdf;
pub mod keys;
pub mod proof;
pub mod providers;
pub mod runtime;
pub mod location;
pub mod mcp;
pub mod mail;
pub mod media;
pub mod models;
pub mod ocr;
pub mod opener;
pub mod paths;
pub mod personal;
pub mod settings;
pub mod shortcut;
pub mod star;
pub mod startup;
pub mod text;
pub mod updates;
pub mod usn;
pub mod vision;
pub mod watcher;
pub mod win_native;
#[cfg(not(windows))]
pub mod mac;

pub use index::{Excerpt, Index, LiveIndex, SearchOptions, SearchResult};
pub use indexer::{update, update_with, Progress, Summary};
pub use settings::{data_home, Settings};

/// Test helper: writes a Windows-style test path in the current platform's form.
#[cfg(test)]
pub fn native(path: &'static str) -> &'static str {
    if cfg!(windows) { path } else { Box::leak(path.replacen("C:\\", "/", 1).replace('\\', "/").into_boxed_str()) }
}
