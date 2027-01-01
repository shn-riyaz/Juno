//! Shared path normalization, safety checks, cloud-file detection, and NTFS file identity helpers.
//! Ports juno/paths.py and keeps indexing, watching, and search consistent on Windows and Unix.

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

const SKIP_DIRS: &[&str] = &["node_modules", "__pycache__", "$recycle.bin", "system volume information", "appdata"];
#[cfg(target_os = "macos")]
const MAC_SKIP_SUFFIXES: &[&str] = &[".app", ".framework", ".bundle", ".photoslibrary", ".xcarchive"];
#[cfg(target_os = "macos")]
const MAC_SKIP_DIRS: &[&str] = &["site-packages", "_internal"];
const SECRET_SUFFIXES: &[&str] =
    &[".pem", ".key", ".pfx", ".p12", ".kdbx", ".keychain", ".ovpn", ".gpg", ".asc", ".jks", ".keystore", ".ppk"];
static SECRET_NAMES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(^id_(rsa|dsa|ecdsa|ed25519)\b)|(^\.?env(\..*)?$)|(^\.(netrc|npmrc|pypirc|git-credentials)$)|password|passwd|secret|credential|private[_-]?key|api[_-]?key|token",
    )
    .unwrap()
});

/// Python's `os.path.normcase`: fold separators to `\` and lowercase on Windows; unchanged elsewhere.
pub fn normcase(path: &str) -> String {
    if cfg!(windows) {
        path.replace('/', "\\").to_lowercase()
    } else {
        path.to_string()
    }
}

/// Python's `os.path.realpath`, without Windows' `\\?\` verbatim prefix; falls back to `path` if unresolvable.
pub fn realpath(path: &Path) -> PathBuf {
    if let Ok(real) = dunce::canonicalize(path) {
        return real;
    }
    // A path that doesn't exist (yet) still gets its existing parent resolved, so /var/x and /private/var/x compare equal.
    let mut tail: Vec<&std::ffi::OsStr> = vec![];
    let mut cur = path;
    while let (Some(parent), Some(name)) = (cur.parent(), cur.file_name()) {
        tail.push(name);
        if let Ok(mut real) = dunce::canonicalize(parent) {
            real.extend(tail.iter().rev());
            return real;
        }
        cur = parent;
    }
    path.to_path_buf()
}

/// Python's `paths.canonical`: resolve symlinks/junctions and fold case/separators for comparison.
pub fn canonical(path: &str) -> String {
    normcase(&realpath(Path::new(path)).to_string_lossy())
}

/// True when `path` is equal to `root` or strictly inside it, handling trailing separators cleanly.
pub fn is_within(root: &Path, path: &Path) -> bool {
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let r = canonical(&root.to_string_lossy());
    let p = canonical(&path.to_string_lossy());
    let r_trimmed = r.trim_end_matches(sep);
    if r_trimmed.is_empty() {
        return p.starts_with(sep);
    }
    p == r_trimmed || p.starts_with(&format!("{r_trimmed}{sep}"))
}

/// File names that typically hold keys, passwords, or tokens (`paths.looks_secret`).
pub fn looks_secret(name: &str) -> bool {
    let lowered = name.to_lowercase();
    let suffix = match lowered.rfind('.') {
        Some(at) if at > 0 => &lowered[at..],
        _ => "",
    };
    SECRET_SUFFIXES.contains(&suffix) || SECRET_NAMES.is_match(&lowered)
}

/// Folders discovery and watching always skip (dot-folders, build/cache/system dirs, macOS bundles).
pub fn skip_dir(name: &str) -> bool {
    let lowered = name.to_lowercase();
    #[cfg(target_os = "macos")]
    {
        if MAC_SKIP_SUFFIXES.iter().any(|s| lowered.ends_with(s)) || MAC_SKIP_DIRS.contains(&lowered.as_str()) {
            return true;
        }
    }
    name.starts_with('.') || SKIP_DIRS.contains(&lowered.as_str())
}

fn user_home() -> Option<PathBuf> {
    if cfg!(windows) {
        std::env::var_os("USERPROFILE").map(PathBuf::from).or_else(|| {
            let drive = std::env::var_os("HOMEDRIVE")?;
            let path = std::env::var_os("HOMEPATH")?;
            let mut p = PathBuf::from(drive);
            p.push(path);
            Some(p)
        })
    } else {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

fn env_dir(names: &[&str]) -> Option<PathBuf> {
    names.iter().find_map(|n| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from))
}

/// Why `folder` may not be tracked, or `None` when it is fine (`juno/paths.py:forbidden_reason`).
pub fn forbidden_reason(folder: &Path, data_home: Option<&Path>) -> Option<String> {
    if !folder.is_dir() {
        return Some("That folder does not exist.".into());
    }
    let real = realpath(folder);
    if real.parent().is_none() || real.parent() == Some(real.as_path()) {
        return Some("For privacy, Juno won’t track a whole drive. Choose a folder such as Downloads or Documents.".into());
    }
    let mut blocked: Vec<PathBuf> = vec![];
    if let Some(home) = user_home() {
        let home_real = realpath(&home);
        if canonical(&real.to_string_lossy()) == canonical(&home_real.to_string_lossy()) {
            return Some(
                "For privacy, Juno won’t track your whole user folder. Choose Downloads, Documents, Pictures or another folder.".into(),
            );
        }
        blocked.push(home_real.join("AppData"));
        #[cfg(target_os = "macos")]
        blocked.push(home_real.join("Library"));
    }
    for names in [
        &["SystemRoot", "WINDIR"][..],
        &["ProgramFiles"][..],
        &["ProgramFiles(x86)"][..],
        &["ProgramData"][..],
    ] {
        if let Some(dir) = env_dir(names) {
            blocked.push(dir);
        }
    }
    #[cfg(target_os = "macos")]
    {
        for p in ["/System", "/Library", "/Applications", "/usr", "/bin", "/sbin", "/etc"] {
            blocked.push(PathBuf::from(p));
        }
    }
    if let Some(dh) = data_home {
        blocked.push(dh.to_path_buf());
    }
    for place in blocked {
        if is_within(&place, &real) {
            let label = place
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| place.to_string_lossy().into_owned());
            return Some(format!("Juno can’t track system or app folders ({label}). Choose a folder with your own files."));
        }
    }
    None
}

/// Reason why `folder` cannot be tracked because it overlaps Juno's chat history directory.
pub fn chats_overlap_reason(folder: &Path, chats_dir: &Path) -> Option<String> {
    if is_within(folder, chats_dir) || is_within(chats_dir, folder) {
        return Some("That folder overlaps Juno’s chat history folder. Choose a different folder with your own files.".into());
    }
    None
}

/// True for symlinks and junctions, without rejecting OneDrive cloud folders or WOF-compressed files.
pub fn is_reparse_link(meta: &std::fs::Metadata) -> bool {
    // On Windows, Rust's FileType::is_symlink checks IO_REPARSE_TAG_SYMLINK and IO_REPARSE_TAG_MOUNT_POINT only,
    // so OneDrive cloud reparse points and WOF-compressed files are preserved.
    meta.file_type().is_symlink()
}

/// True for online-only cloud placeholder files (e.g. OneDrive Files On-Demand) without hydrating them.
pub fn is_online_only_cloud(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_OFFLINE: u32 = 0x1000;
        const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
        const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
        let attrs = meta.file_attributes();
        (attrs & (FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)) != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Zero-admin 128-bit NTFS file ID via `GetFileInformationByHandleEx(FileIdInfo)`.
/// Returns `None` on non-Windows platforms or if the file ID cannot be queried.
pub fn ntfs_file_id(path: &Path) -> Option<[u8; 16]> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FileIdInfo, GetFileInformationByHandleEx, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        };

        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateFileW(
                wide.as_ptr(),
                FILE_READ_ATTRIBUTES,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                return None;
            }
            let mut info: FILE_ID_INFO = std::mem::zeroed();
            let ok = GetFileInformationByHandleEx(
                handle,
                FileIdInfo,
                (&mut info as *mut FILE_ID_INFO).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            );
            CloseHandle(handle);
            if ok == 0 {
                return None;
            }
            let id = info.FileId.Identifier;
            if id.iter().all(|&b| b == 0) {
                None
            } else {
                Some(id)
            }
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Human-readable byte size (`B`, `KB`, `MB`, `GB`).
pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MB {
        format!("{:.1} KB", b / KB)
    } else if b < GB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.1} GB", b / GB)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normcase_folds_windows_separators_and_case() {
        if cfg!(windows) {
            assert_eq!(normcase("C:/Users/Alice/Docs"), r"c:\users\alice\docs");
        } else {
            assert_eq!(normcase("/home/Alice/Docs"), "/home/Alice/Docs");
        }
    }

    #[test]
    fn is_within_handles_trailing_separators_and_prefixes() {
        let base = std::env::temp_dir().join(format!("juno-paths-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("docs");
        let sibling = base.join("docs2");
        let nested = root.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        assert!(is_within(&root, &root));
        assert!(is_within(&root, &nested));
        assert!(is_within(&root, &root.join("report.pdf")));
        assert!(!is_within(&root, &sibling));
        assert!(!is_within(&root, &sibling.join("other.pdf")));

        let root_with_sep = if cfg!(windows) {
            PathBuf::from(format!("{}\\", root.display()))
        } else {
            PathBuf::from(format!("{}/", root.display()))
        };
        assert!(is_within(&root_with_sep, &nested));
        assert!(!is_within(&root_with_sep, &sibling));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn forbidden_reason_rejects_missing_drive_and_data_home() {
        let base = std::env::temp_dir().join(format!("juno-forbidden-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let missing = base.join("does-not-exist");
        assert!(forbidden_reason(&missing, None).is_some());

        let data_home = base.join("juno-data");
        let inside_data = data_home.join("sub");
        std::fs::create_dir_all(&inside_data).unwrap();
        assert!(forbidden_reason(&data_home, Some(&data_home)).is_some());
        assert!(forbidden_reason(&inside_data, Some(&data_home)).is_some());

        let ok_dir = base.join("notes");
        std::fs::create_dir_all(&ok_dir).unwrap();
        let in_appdata = normcase(&ok_dir.to_string_lossy()).contains("\\appdata\\");
        if in_appdata {
            // On Windows std::env::temp_dir() lives inside AppData\Local\Temp, which must itself be blocked.
            assert!(forbidden_reason(&ok_dir, Some(&data_home)).is_some_and(|r| r.contains("AppData")));
        } else {
            assert!(forbidden_reason(&ok_dir, Some(&data_home)).is_none());
        }

        #[cfg(windows)]
        {
            if let Some(win) = env_dir(&["SystemRoot", "WINDIR"]) {
                assert!(forbidden_reason(&win, None).is_some());
                if let Some(drive) = win.ancestors().last() {
                    assert!(forbidden_reason(drive, None).is_some());
                }
            }
        }
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn chats_overlap_reason_detects_both_directions() {
        let base = std::env::temp_dir().join(format!("juno-chats-overlap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let chats = base.join("data").join("chats");
        let other = base.join("docs");
        std::fs::create_dir_all(&chats).unwrap();
        std::fs::create_dir_all(&other).unwrap();

        assert!(chats_overlap_reason(&base.join("data"), &chats).is_some());
        assert!(chats_overlap_reason(&chats, &chats).is_some());
        assert!(chats_overlap_reason(&chats.join("2026"), &chats).is_some());
        assert!(chats_overlap_reason(&other, &chats).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn format_bytes_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GB");
    }
}
