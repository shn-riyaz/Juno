//! The notice that a newer Juno is released (juno-core::updates does the asking).
//!
//! A thread asks juno-core every hour whether there is a release to announce; juno-core goes to GitHub at most once a
//! day and announces each version once. When there is one, the tray icon shows a Windows notification ("Juno 0.2.0 is
//! available") and the tray menu gets "Get Juno 0.2.0…": both open the release page. A small window under
//! the panel and a row in Settings → General say so too, until this copy is updated. Juno never installs anything.
//! Settings' check_updates (on by default) is read before every check, so turning it off stops the asking.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use juno_core::updates::{self, Release};

/// The release page of the version announced, opened by a click on the notification or the menu item.
static PAGE: Mutex<Option<String>> = Mutex::new(None);

pub fn page() -> Option<String> {
    PAGE.lock().unwrap().clone()
}

/// The newer release to offer in the app, when Settings lets Juno check for updates (``open_page`` then opens its page).
pub fn offered(home: &std::path::Path) -> Option<Release> {
    let release = juno_core::settings::Settings::load(home).check_updates.then(|| updates::available(home)).flatten();
    *PAGE.lock().unwrap() = release.as_ref().map(|r| r.url.clone());
    release
}

pub fn open_page() {
    if let Some(url) = page() {
        open_url(&url);
    }
}

/// Opens an https address in the default browser via `juno_core::opener::open_url` (ShellExecuteW).
pub fn open_url(url: &str) {
    if let Err(err) = juno_core::opener::open_url(url) {
        eprintln!("Could not open URL: {err}");
    }
}

/// Starts the hourly check; ``found`` runs (on this thread) with each release to announce.
pub fn watch(home: PathBuf, found: impl Fn(Release) + Send + 'static) {
    let _ = std::thread::Builder::new().name("updates".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(60)); // not while Juno starts
        loop {
            if juno_core::settings::Settings::load(&home).check_updates {
                match updates::check(&home, &updates::releases_url(), false) {
                    Ok(Some(release)) => {
                        *PAGE.lock().unwrap() = Some(release.url.clone());
                        updates::mark_notified(&home, &release.version);
                        found(release);
                    }
                    Ok(None) => {}
                    Err(problem) => eprintln!("{problem}"),
                }
            }
            std::thread::sleep(Duration::from_secs(3600));
        }
    });
}

/// The notification's words.
pub fn words(release: &Release) -> (String, String) {
    (
        format!("Juno {} is available", release.version),
        format!("You have Juno {}. Click to open the download page.", updates::current()),
    )
}

#[cfg(windows)]
pub mod tray {
    //! A notification from the tray icon (Shell_NotifyIconW with NIF_INFO, shown by Windows 10 and 11 as a toast),
    //! and a click on it (NIN_BALLOONUSERCLICK, which tray-icon's window passes over: its window procedure is wrapped).
    //! The indexing notices (indexing.rs) are shown from here too.

    use std::collections::VecDeque;
    use std::sync::{Arc, LazyLock, Mutex};

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_INFO, NIIF_INFO, NIIF_USER, NIM_MODIFY, NOTIFYICONDATAW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, LoadIconW, SetWindowLongPtrW, GWLP_WNDPROC, IDI_APPLICATION, WM_USER, WNDPROC,
    };

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> *mut std::ffi::c_void;
    }

    /// tray-icon's callback message.
    const TRAY_MESSAGE: u32 = 6002;
    /// tray-icon numbers its icons from a counter it shares with its ids (Juno's one icon is 2 today): the notice goes
    /// to the first of these numbers that names an icon of the window (Juno has one).
    const ICON_IDS: std::ops::RangeInclusive<u32> = 1..=8;
    const NIN_BALLOONUSERCLICK: u32 = WM_USER + 5;
    const MAX_HISTORY: usize = 8;

    static mut PREVIOUS: WNDPROC = None;

    pub type Clicked = Arc<dyn Fn() + Send + Sync>;

    struct Entry {
        #[allow(dead_code)]
        kind: String,
        action: Clicked,
    }

    /// Recent notification click handlers (newest at back) so distinct kinds don't silently clobber each other.
    static CLICKED: LazyLock<Mutex<VecDeque<Entry>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));
    /// Latest handler by key (e.g. "update", "indexing", "engine").
    static LATEST_KIND: LazyLock<Mutex<Option<String>>> = LazyLock::new(|| Mutex::new(None));

    unsafe extern "system" fn procedure(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if message == TRAY_MESSAGE && (lparam as u32 & 0xffff) == NIN_BALLOONUSERCLICK {
            let action = {
                let latest = LATEST_KIND.lock().unwrap().clone();
                let queue = CLICKED.lock().unwrap();
                latest
                    .and_then(|k| queue.iter().rev().find(|e| e.kind == k).map(|e| e.action.clone()))
                    .or_else(|| queue.back().map(|e| e.action.clone()))
            };
            if let Some(clicked) = action {
                clicked();
            }
        }
        unsafe { CallWindowProcW(PREVIOUS, hwnd, message, wparam, lparam) }
    }

    /// Hears clicks on notifications from the tray icon whose window is ``hwnd`` (once, on the UI thread).
    pub fn listen(hwnd: HWND) {
        unsafe {
            let previous = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, procedure as *const () as usize as isize);
            PREVIOUS = std::mem::transmute::<isize, WNDPROC>(previous);
        }
    }

    /// Encodes UTF-8 into a fixed UTF-16 buffer without splitting a surrogate pair.
    pub fn wide<const N: usize>(text: &str) -> [u16; N] {
        let mut out = [0u16; N];
        if N <= 1 {
            return out;
        }
        let max_units = N - 1;
        let mut pos = 0usize;
        for ch in text.chars() {
            let mut buf = [0u16; 2];
            let units = ch.encode_utf16(&mut buf);
            if pos + units.len() > max_units {
                break;
            }
            for &u in units.iter() {
                out[pos] = u;
                pos += 1;
            }
        }
        out
    }

    fn load_balloon_icon() -> *mut std::ffi::c_void {
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let mut icon = LoadIconW(module, 1usize as *const u16); // IDI_ICON1 if embedded by build.rs
            if icon.is_null() {
                icon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            }
            icon
        }
    }

    /// Shows ``title`` and ``text`` from the tray icon whose window is ``hwnd``; ``clicked`` runs (on the UI thread)
    /// when it is clicked.
    #[allow(dead_code)]
    pub fn notify(hwnd: HWND, title: &str, text: &str, clicked: Clicked) -> bool {
        notify_kind(hwnd, "default", title, text, clicked)
    }

    /// Same as [`notify`], tagged with `kind` so distinct notification categories keep their own history entry.
    pub fn notify_kind(hwnd: HWND, kind: &str, title: &str, text: &str, clicked: Clicked) -> bool {
        {
            let mut queue = CLICKED.lock().unwrap();
            queue.retain(|e| e.kind != kind);
            if queue.len() >= MAX_HISTORY {
                queue.pop_front();
            }
            queue.push_back(Entry { kind: kind.to_string(), action: clicked });
        }
        *LATEST_KIND.lock().unwrap() = Some(kind.to_string());
        unsafe {
            let mut data: NOTIFYICONDATAW = std::mem::zeroed();
            data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            data.hWnd = hwnd;
            data.uFlags = NIF_INFO;
            data.szInfoTitle = wide(title);
            data.szInfo = wide(text);
            let icon = load_balloon_icon();
            if !icon.is_null() {
                data.hBalloonIcon = icon;
                data.dwInfoFlags = NIIF_USER;
            } else {
                data.dwInfoFlags = NIIF_INFO;
            }
            ICON_IDS.into_iter().any(|id| {
                data.uID = id;
                Shell_NotifyIconW(NIM_MODIFY, &data) != 0
            })
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn wide_never_splits_surrogate_pair() {
        // '😀' takes 2 UTF-16 code units. With N = 3 (2 usable units + NUL), after 'a' (1 unit), '😀' won't fit -> stopped cleanly.
        let w: [u16; 3] = super::tray::wide("a😀b");
        assert_eq!(w, [b'a' as u16, 0, 0]);
        let w2: [u16; 4] = super::tray::wide("a😀b");
        let end = w2.iter().position(|&c| c == 0).unwrap();
        assert_eq!(String::from_utf16(&w2[..end]).unwrap(), "a😀");
    }
}
