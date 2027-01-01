//! Open a file at a spot (a PDF at a page, a video at a moment), reveal in Explorer, or open an HTTPS URL.
//! Port of juno/opener.py, using native Win32 APIs (`AssocQueryStringW`, `ShellExecuteW`, `SHOpenFolderAndSelectItems`)
//! instead of `explorer.exe <path>` or `rundll32.exe`.

use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Map, Value};

const BROWSERS: &[&str] = &["msedge.exe", "chrome.exe", "firefox.exe", "brave.exe"];
const ACROBAT: &[&str] = &["acrobat.exe", "acrord32.exe", "acrobat reader.exe"];
const VIDEO_SUFFIXES: &[&str] = &[".mp4", ".mkv", ".mov", ".avi", ".webm", ".m4v", ".wmv", ".mpeg", ".mpg"];

/// Returns `value` as an `i64` when it is a plain JSON number (not a bool or NaN) >= `minimum`.
fn whole(value: Option<&Value>, minimum: i64) -> Option<i64> {
    let n = value?.as_f64()?;
    if !n.is_finite() {
        return None;
    }
    let i = n as i64;
    (i >= minimum).then_some(i)
}

/// Percent-encodes an absolute path as a `file:///` URI (matching Python's `Path.as_uri()`).
fn file_uri(path: &str) -> String {
    let mut normalized = path.replace('\\', "/");
    let is_windows_drive = normalized.len() >= 2
        && normalized.as_bytes()[0].is_ascii_alphabetic()
        && normalized.as_bytes()[1] == b':';
    if is_windows_drive {
        normalized = format!("/{normalized}");
    } else if !normalized.starts_with('/') {
        normalized = format!("/{normalized}");
    }
    let mut out = String::from("file://");
    for byte in normalized.bytes() {
        let keep = byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b':');
        if keep {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Builds the argument list that opens `path` at `loc` (`page` or `seconds`) in `handler_exe`,
/// or `None` when that application cannot be told where to start.
pub fn command_for(handler_exe: &str, path: &str, loc: &Map<String, Value>) -> Option<Vec<String>> {
    if handler_exe.is_empty() || path.is_empty() || !Path::new(path).is_absolute() {
        return None;
    }
    let app = Path::new(handler_exe).file_name()?.to_string_lossy().to_lowercase();
    let suffix = Path::new(path)
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let page = whole(loc.get("page"), 1);
    let seconds = whole(loc.get("seconds"), 0);

    if suffix == ".pdf" {
        if let Some(p) = page {
            if BROWSERS.contains(&app.as_str()) {
                return Some(vec![handler_exe.to_string(), format!("{}#page={p}", file_uri(path))]);
            }
            if app == "sumatrapdf.exe" {
                return Some(vec![handler_exe.to_string(), "-page".to_string(), p.to_string(), path.to_string()]);
            }
            if ACROBAT.contains(&app.as_str()) {
                return Some(vec![handler_exe.to_string(), "/A".to_string(), format!("page={p}"), path.to_string()]);
            }
        }
    }

    if VIDEO_SUFFIXES.contains(&suffix.as_str()) {
        if let Some(s) = seconds {
            if app == "vlc.exe" {
                return Some(vec![handler_exe.to_string(), format!("--start-time={s}"), path.to_string()]);
            }
            if app == "mpv.exe" {
                return Some(vec![handler_exe.to_string(), format!("--start={s}"), path.to_string()]);
            }
        }
    }

    None
}

/// The executable Windows opens this file type with, or `None` (read-only lookup via `AssocQueryStringW`).
pub fn default_handler(path: &str) -> Option<String> {
    #[cfg(windows)]
    {
        win::default_handler(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// Opens `path` at `loc` when its default handler supports deep-linking, otherwise via `ShellExecuteW`.
/// Returns `Ok(true)` if launched with a targeted location switch, `Ok(false)` for plain open.
pub fn open_at(path: &str, loc: Option<&Map<String, Value>>) -> Result<bool, String> {
    if !Path::new(path).exists() {
        return Err(format!("Path does not exist: {path}"));
    }
    if let Some(loc) = loc {
        if let Some(handler) = default_handler(path) {
            if let Some(command) = command_for(&handler, path, loc) {
                if let Some((exe, args)) = command.split_first() {
                    let mut cmd = Command::new(exe);
                    cmd.args(args)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW
                        cmd.creation_flags(0x0000_0008 | 0x0000_0200 | 0x0800_0000);
                    }
                    if cmd.spawn().is_ok() {
                        return Ok(true);
                    }
                }
            }
        }
    }
    shell_open(path)?;
    Ok(false)
}

/// Reveals `path` in File Explorer using `SHOpenFolderAndSelectItems` (fallback to `explorer.exe /select,"..."`).
pub fn reveal(path: &str) -> Result<(), String> {
    if !Path::new(path).exists() {
        return Err(format!("Path does not exist: {path}"));
    }
    #[cfg(windows)]
    {
        if win::reveal(path).is_ok() {
            return Ok(());
        }
        use std::os::windows::process::CommandExt;
        Command::new("explorer.exe")
            .raw_arg(format!("/select,\"{path}\""))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not reveal file: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .args(["-R", path])
            .spawn()
            .map_err(|e| format!("Could not reveal file: {e}"))?;
        Ok(())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        let parent = Path::new(path).parent().unwrap_or_else(|| Path::new("."));
        Command::new("xdg-open")
            .arg(parent)
            .spawn()
            .map_err(|e| format!("Could not reveal file: {e}"))?;
        Ok(())
    }
}

/// Opens one of the user's own bookmarks: a web address, nothing else (no file:, no app links).
pub fn open_web(url: &str) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(|c| c.is_control() || c == '"') {
        return Err("Only web addresses can be opened".into());
    }
    shell_open(url)
}

/// Opens an `https://` URL using `ShellExecuteW` (never `rundll32.exe`).
pub fn open_url(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Only https:// URLs are allowed".into());
    }
    shell_open(url)
}

fn shell_open(target: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::shell_execute_open(target)
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Could not open {target}: {e}"))?;
        Ok(())
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map_err(|e| format!("Could not open {target}: {e}"))?;
        Ok(())
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{PCWSTR, w};
    use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{ILCreateFromPathW, ILFree, SHOpenFolderAndSelectItems, ShellExecuteW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    const ASSOCF_NOTRUNCATE: u32 = 0x20;
    const ASSOCF_REMAPRUNDLL: u32 = 0x80;
    const ASSOCSTR_EXECUTABLE: u32 = 2;

    #[link(name = "shlwapi")]
    extern "system" {
        fn AssocQueryStringW(
            flags: u32,
            str_type: u32,
            psz_assoc: *const u16,
            psz_extra: *const u16,
            psz_out: *mut u16,
            pcch_out: *mut u32,
        ) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn default_handler(path: &str) -> Option<String> {
        let ext = Path::new(path).extension()?;
        let assoc = to_wide(&format!(".{}", ext.to_string_lossy().to_lowercase()));
        let verb = to_wide("open");
        let mut size: u32 = 1024;
        let mut buffer = vec![0u16; size as usize];
        let hr = unsafe {
            AssocQueryStringW(
                ASSOCF_NOTRUNCATE | ASSOCF_REMAPRUNDLL,
                ASSOCSTR_EXECUTABLE,
                assoc.as_ptr(),
                verb.as_ptr(),
                buffer.as_mut_ptr(),
                &mut size,
            )
        };
        if hr != 0 {
            return None;
        }
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        let value = String::from_utf16_lossy(&buffer[..end]);
        (!value.is_empty() && Path::new(&value).is_file()).then_some(value)
    }

    pub fn shell_execute_open(target: &str) -> Result<(), String> {
        let wide = to_wide(target);
        let result = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                PCWSTR(wide.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (result.0 as isize) <= 32 {
            return Err(format!("ShellExecuteW failed ({}) for {target}", result.0 as isize));
        }
        Ok(())
    }

    pub fn reveal(path: &str) -> Result<(), String> {
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let need_uninit = com.is_ok();
        if com.is_err() && com != RPC_E_CHANGED_MODE {
            return Err(format!("CoInitializeEx failed ({com:?})"));
        }
        let wide = to_wide(path);
        let res = unsafe {
            let pidl = ILCreateFromPathW(PCWSTR(wide.as_ptr()));
            if pidl.is_null() {
                Err("ILCreateFromPathW returned null".to_string())
            } else {
                let hr = SHOpenFolderAndSelectItems(pidl, None, 0);
                ILFree(Some(pidl));
                hr.map_err(|e| format!("SHOpenFolderAndSelectItems failed: {e}"))
            }
        };
        if need_uninit {
            unsafe { CoUninitialize() };
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(windows)]
    #[test]
    fn command_for_supported_and_unknown_apps() {
        let pdf = if cfg!(windows) { r"C:\Docs\Q3 Report #1.pdf" } else { "/docs/Q3 Report #1.pdf" };
        let vid = if cfg!(windows) { r"C:\Videos\demo.mp4" } else { "/videos/demo.mp4" };

        let page_loc = json!({ "page": 3 }).as_object().cloned().unwrap();
        let edge_cmd = command_for(r"C:\Program Files\Edge\msedge.exe", pdf, &page_loc).unwrap();
        assert_eq!(edge_cmd.len(), 2);
        assert!(edge_cmd[1].starts_with("file:///"), "got {}", edge_cmd[1]);
        assert!(edge_cmd[1].ends_with("#page=3"), "got {}", edge_cmd[1]);
        assert!(edge_cmd[1].contains("%20") && edge_cmd[1].contains("%23"), "got {}", edge_cmd[1]);

        let sumatra_cmd = command_for(r"C:\Apps\SumatraPDF.exe", pdf, &page_loc).unwrap();
        assert_eq!(sumatra_cmd, vec![r"C:\Apps\SumatraPDF.exe", "-page", "3", pdf]);

        let acrobat_cmd = command_for(r"C:\Apps\AcroRd32.exe", pdf, &page_loc).unwrap();
        assert_eq!(acrobat_cmd, vec![r"C:\Apps\AcroRd32.exe", "/A", "page=3", pdf]);

        let sec_loc = json!({ "seconds": 45.9 }).as_object().cloned().unwrap();
        let vlc_cmd = command_for(r"C:\Apps\vlc.exe", vid, &sec_loc).unwrap();
        assert_eq!(vlc_cmd, vec![r"C:\Apps\vlc.exe", "--start-time=45", vid]);

        let mpv_cmd = command_for(r"C:\Apps\mpv.exe", vid, &sec_loc).unwrap();
        assert_eq!(mpv_cmd, vec![r"C:\Apps\mpv.exe", "--start=45", vid]);

        assert!(command_for(r"C:\Apps\unknown.exe", pdf, &page_loc).is_none());
        assert!(command_for(r"C:\Apps\unknown.exe", vid, &sec_loc).is_none());
        assert!(command_for(r"C:\Apps\vlc.exe", pdf, &page_loc).is_none());
        assert!(command_for(r"C:\Apps\msedge.exe", vid, &sec_loc).is_none());
        assert!(open_url("http://example.com").is_err());
        assert!(open_url("file:///C:/Windows/win.ini").is_err());
    }
}
