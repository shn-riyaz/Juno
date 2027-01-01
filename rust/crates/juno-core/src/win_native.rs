//! Native Windows desktop integration: single-instance mutex, multi-client named-pipe IPC daemon,
//! foreground Explorer (`in:here`) and `#32770` File Open/Save dialog context + injection,
//! Shell thumbnails (`IShellItemImageFactory`), OLE `CF_HDROP` drag-out, EcoQoS/background threads,
//! game/presentation busy detection, classic HKCU context menu, AppUserModelID, and focus helpers.
//!
//! All functions degrade cleanly to no-ops (`None` / `Err` / `false`) off Windows.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[derive(Debug, Clone)]
pub struct DialogContext {
    pub app: String,
    pub hwnd: isize,
    pub is_file_dialog: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ForegroundContext {
    pub hwnd: isize,
    pub explorer_folder: Option<PathBuf>,
    pub file_dialog: Option<DialogContext>,
}

/// Stable 16-hex-char fingerprint for a Juno data folder.
fn home_hash(home: &Path) -> String {
    let canonical = dunce::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let mut text = canonical.to_string_lossy().into_owned();
    if cfg!(windows) {
        text = text.replace('/', "\\").to_lowercase();
    }
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Named-pipe path scoped to `home`: `\\.\pipe\juno-mcp-<16hex>`.
pub fn pipe_name(home: &Path) -> String {
    format!(r"\\.\pipe\juno-mcp-{}", home_hash(home))
}

/// Holds the single-instance Win32 mutex for the lifetime of the app process.
pub struct InstanceGuard {
    #[cfg(windows)]
    handle: isize,
    #[cfg(not(windows))]
    _private: (),
}

impl Drop for InstanceGuard {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            if self.handle != 0 {
                windows_sys::Win32::Foundation::CloseHandle(self.handle as _);
            }
        }
    }
}

/// Acquires `Local\JunoDesktop-<16hex>`. Returns `None` if another instance already holds it.
pub fn acquire_single_instance(home: &Path) -> Option<InstanceGuard> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
        use windows_sys::Win32::System::Threading::CreateMutexW;

        let name = format!(r"Local\JunoDesktop-{}", home_hash(home));
        let wide: Vec<u16> = std::ffi::OsStr::new(&name).encode_wide().chain(std::iter::once(0)).collect();
        let handle = unsafe { CreateMutexW(std::ptr::null(), 1, wide.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle) };
            return None;
        }
        Some(InstanceGuard { handle: handle as isize })
    }
    #[cfg(not(windows))]
    {
        let _ = home;
        Some(InstanceGuard { _private: () })
    }
}

/// Connects to the running daemon's named pipe, sends `line\n`, and returns one response line.
pub fn try_send_ipc(home: &Path, line: &str, timeout_ms: u32) -> Option<String> {
    #[cfg(windows)]
    {
        win_ipc::try_send(home, line, timeout_ms)
    }
    #[cfg(not(windows))]
    {
        let _ = (home, line, timeout_ms);
        None
    }
}

/// Starts a multi-client named-pipe IPC server handling line-delimited requests.
/// Runs its accept loop on a dedicated background thread and returns immediately.
pub fn start_ipc_server(home: PathBuf, handler: impl Fn(String) -> String + Send + Sync + 'static) {
    #[cfg(windows)]
    {
        win_ipc::start_server(home, handler);
    }
    #[cfg(not(windows))]
    {
        let _ = (home, handler);
    }
}

/// Inspects the foreground window for a File Explorer folder (`in:here`) or `#32770` File Open/Save dialog.
pub fn foreground_context() -> ForegroundContext {
    #[cfg(windows)]
    {
        win_shell::foreground_context()
    }
    #[cfg(not(windows))]
    {
        ForegroundContext::default()
    }
}

/// Injects `path` into a Win32 `#32770` File Open/Save dialog and triggers `IDOK`.
pub fn inject_file_dialog(hwnd: isize, path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_shell::inject_file_dialog(hwnd, path)
    }
    #[cfg(not(windows))]
    {
        let _ = (hwnd, path);
        Err("File dialog injection is only available on Windows".into())
    }
}

/// Fetches a Windows Shell thumbnail as `(width, height, rgb8_bytes)`.
pub fn shell_thumbnail(path: &Path, size: u32) -> Option<(usize, usize, Vec<u8>)> {
    #[cfg(windows)]
    {
        win_thumb::shell_thumbnail(path, size)
    }
    #[cfg(not(windows))]
    {
        let _ = (path, size);
        None
    }
}

/// Starts a native OLE `CF_HDROP` drag-and-drop operation for `paths`.
pub fn drag_files_out(paths: &[String]) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_drag::drag_files_out(paths)
    }
    #[cfg(not(windows))]
    {
        let _ = paths;
        Err("OLE drag-out is only available on Windows".into())
    }
}

/// Background I/O and CPU priority for the calling thread, and (Windows 11) its efficiency cores. Only ever the thread:
/// a switch for the whole process would slow searching too.
pub fn set_thread_background(on: bool) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadInformation, SetThreadPriority, ThreadPowerThrottling, THREAD_MODE_BACKGROUND_BEGIN,
            THREAD_MODE_BACKGROUND_END, THREAD_POWER_THROTTLING_CURRENT_VERSION, THREAD_POWER_THROTTLING_EXECUTION_SPEED,
            THREAD_POWER_THROTTLING_STATE,
        };
        let mode = if on { THREAD_MODE_BACKGROUND_BEGIN } else { THREAD_MODE_BACKGROUND_END };
        let _ = SetThreadPriority(GetCurrentThread(), mode as i32);
        // off: no mask, so Windows decides again
        let speed = if on { THREAD_POWER_THROTTLING_EXECUTION_SPEED } else { 0 };
        let state = THREAD_POWER_THROTTLING_STATE { Version: THREAD_POWER_THROTTLING_CURRENT_VERSION, ControlMask: speed, StateMask: speed };
        let _ = SetThreadInformation(
            GetCurrentThread(),
            ThreadPowerThrottling,
            (&state as *const THREAD_POWER_THROTTLING_STATE).cast(),
            std::mem::size_of::<THREAD_POWER_THROTTLING_STATE>() as u32,
        );
    }
    #[cfg(not(windows))]
    crate::mac::set_thread_background(on);
}

/// Returns a short reason string when the user is in a fullscreen game, presentation, or busy app.
pub fn user_busy_reason() -> Option<&'static str> {
    #[cfg(windows)]
    {
        use windows::Win32::UI::Shell::{
            SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
        };
        let state = unsafe { SHQueryUserNotificationState() }.ok()?;
        if state == QUNS_RUNNING_D3D_FULL_SCREEN {
            Some("fullscreen")
        } else if state == QUNS_PRESENTATION_MODE {
            Some("presentation")
        } else if state == QUNS_BUSY {
            Some("busy")
        } else if in_call() {
            Some("call")
        } else {
            None
        }
    }
    #[cfg(not(windows))]
    {
        crate::mac::user_busy_reason()
    }
}

/// The apps people hold calls in, as they appear in Windows' list of programs using the microphone.
const CALL_APPS: [&str; 9] = ["zoom", "teams", "webex", "discord", "slack", "skype", "whatsapp", "signal", "telegram"];

/// Whether one of CALL_APPS has the microphone open now. Windows keeps that list for its own privacy settings: an app
/// still using it has no stop time.
#[cfg(windows)]
fn in_call() -> bool {
    use winreg::enums::HKEY_CURRENT_USER;
    const LIST: &str = r"Software\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone";
    let Ok(list) = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey(LIST) else { return false };
    let using = |key: &winreg::RegKey, name: &str| {
        let Ok(app) = key.open_subkey(name) else { return false };
        let time = |value: &str| app.get_value::<u64, _>(value).unwrap_or(u64::MAX);
        let started = time("LastUsedTimeStart");
        // a crash leaves no stop time either: nothing older than 12 hours counts (100 ns ticks since 1601)
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) * 10_000_000 + 116_444_736_000_000_000;
        time("LastUsedTimeStop") == 0 && started != u64::MAX && now.saturating_sub(started) < 12 * 3600 * 10_000_000
    };
    let calls = |name: &str| {
        // desktop apps are listed by path, with # for \
        let app = name.rsplit('#').next().unwrap_or(name).to_lowercase();
        CALL_APPS.iter().any(|a| app.contains(a))
    };
    let busy = |key: &winreg::RegKey| key.enum_keys().flatten().any(|name| calls(&name) && using(key, &name));
    busy(&list) || list.open_subkey("NonPackaged").is_ok_and(|key| busy(&key))
}

/// Adds or removes the classic per-user Explorer context menu entry `"Ask Juno about this"`.
pub fn set_context_menu(exe: &Path, enabled: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let keys = [
            (r"Software\Classes\*\shell\AskJuno", "Ask Juno about this", "--ask-files"),
            (r"Software\Classes\Directory\shell\AskJuno", "Ask Juno about this", "--ask-files"),
            (r"Software\Classes\*\shell\JunoSimilar", "Find similar files in Juno", "--similar"),
        ];
        if !enabled {
            for (key, ..) in keys {
                let _ = hkcu.delete_subkey_all(key);
            }
            return Ok(());
        }
        let exe_str = exe.to_string_lossy().into_owned();
        for (key_path, label, flag) in keys {
            let (key, _) = hkcu.create_subkey(key_path).map_err(|e| e.to_string())?;
            key.set_value("", &label).map_err(|e| e.to_string())?;
            key.set_value("Icon", &exe_str).map_err(|e| e.to_string())?;
            let (cmd_key, _) = key.create_subkey("command").map_err(|e| e.to_string())?;
            cmd_key.set_value("", &format!("\"{exe_str}\" {flag} \"%1\"")).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (exe, enabled);
        Err("Explorer context menu is only available on Windows".into())
    }
}

/// Returns true when the per-user `"Ask Juno about this"` Explorer menu entry is installed.
pub fn context_menu_enabled() -> bool {
    #[cfg(windows)]
    {
        use winreg::enums::HKEY_CURRENT_USER;
        use winreg::RegKey;
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        hkcu.open_subkey(r"Software\Classes\*\shell\AskJuno\command").is_ok()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Sets the process AppUserModelID for taskbar grouping and Windows notifications.
pub fn set_app_user_model_id(id: &str) {
    #[cfg(windows)]
    {
        use windows::core::HSTRING;
        use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
        let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(id)) };
    }
    #[cfg(not(windows))]
    {
        let _ = id;
    }
}

/// Brings `hwnd` to the foreground reliably using `AttachThreadInput` + `BringWindowToTop` + `SetForegroundWindow`.
pub fn force_foreground(hwnd: isize) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId,
            SetForegroundWindow, ShowWindow, SW_RESTORE,
        };
        let target = hwnd as _;
        if target == std::ptr::null_mut() {
            return;
        }
        let fg = GetForegroundWindow();
        let cur_tid = GetCurrentThreadId();
        let fg_tid = if !fg.is_null() { GetWindowThreadProcessId(fg, std::ptr::null_mut()) } else { 0 };
        let attached = fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, 1) != 0;
        let _ = ShowWindow(target, SW_RESTORE);
        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);
        let _ = SetFocus(target);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
    }
}

/// Executable stem/name of the process owning the foreground window (for clipboard source labeling).
pub fn foreground_app_name() -> String {
    #[cfg(windows)]
    {
        let hwnd = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        if hwnd.is_null() {
            return String::new();
        }
        win_shell::window_app_name(hwnd as isize)
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

#[cfg(windows)]
mod win_ipc {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, WaitNamedPipeW,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    const PIPE_BUF: u32 = 64 * 1024;

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub fn try_send(home: &Path, line: &str, timeout_ms: u32) -> Option<String> {
        let name = wide(&pipe_name(home));
        let waited = unsafe { WaitNamedPipeW(name.as_ptr(), timeout_ms) };
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            let _ = waited;
            return None;
        }
        let result = (|| {
            let mut payload = line.trim_end_matches(&['\r', '\n'][..]).to_string();
            payload.push('\n');
            let bytes = payload.as_bytes();
            let mut total = 0usize;
            while total < bytes.len() {
                let mut written = 0u32;
                let ok = unsafe {
                    WriteFile(
                        handle,
                        bytes[total..].as_ptr(),
                        (bytes.len() - total) as u32,
                        &mut written,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || written == 0 {
                    return None;
                }
                total += written as usize;
            }
            let mut response = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let mut read = 0u32;
                let ok = unsafe {
                    ReadFile(
                        handle,
                        chunk.as_mut_ptr(),
                        chunk.len() as u32,
                        &mut read,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || read == 0 {
                    break;
                }
                let slice = &chunk[..read as usize];
                if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                    response.extend_from_slice(&slice[..pos]);
                    break;
                }
                response.extend_from_slice(slice);
                if response.len() > 16 * 1024 * 1024 {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&response).trim_end_matches('\r').to_string();
            (!text.is_empty()).then_some(text)
        })();
        unsafe { CloseHandle(handle) };
        result
    }

    pub fn start_server(home: PathBuf, handler: impl Fn(String) -> String + Send + Sync + 'static) {
        let pipe = pipe_name(&home);
        let handler = Arc::new(handler);
        let _ = std::thread::Builder::new().name("juno-ipc-accept".into()).spawn(move || {
            let name = wide(&pipe);
            loop {
                let handle = unsafe {
                    CreateNamedPipeW(
                        name.as_ptr(),
                        PIPE_ACCESS_DUPLEX,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                        PIPE_UNLIMITED_INSTANCES,
                        PIPE_BUF,
                        PIPE_BUF,
                        0,
                        std::ptr::null(),
                    )
                };
                if handle == INVALID_HANDLE_VALUE {
                    std::thread::sleep(std::time::Duration::from_millis(250));
                    continue;
                }
                let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
                let ok = connected != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if !ok {
                    unsafe { CloseHandle(handle) };
                    continue;
                }
                let raw = handle as isize;
                let handler = Arc::clone(&handler);
                let _ = std::thread::Builder::new().name("juno-ipc-client".into()).spawn(move || {
                    let h = raw as _;
                    let mut pending = Vec::<u8>::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let mut read = 0u32;
                        let ok = unsafe {
                            ReadFile(h, chunk.as_mut_ptr(), chunk.len() as u32, &mut read, std::ptr::null_mut())
                        };
                        if ok == 0 || read == 0 {
                            break;
                        }
                        pending.extend_from_slice(&chunk[..read as usize]);
                        while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                            let line_bytes: Vec<u8> = pending.drain(..=pos).collect();
                            let req = String::from_utf8_lossy(&line_bytes[..pos]).trim_end_matches('\r').to_string();
                            if req.is_empty() {
                                continue;
                            }
                            let mut resp = handler(req);
                            if !resp.ends_with('\n') {
                                resp.push('\n');
                            }
                            let bytes = resp.as_bytes();
                            let mut sent = 0usize;
                            while sent < bytes.len() {
                                let mut written = 0u32;
                                let wok = unsafe {
                                    WriteFile(
                                        h,
                                        bytes[sent..].as_ptr(),
                                        (bytes.len() - sent) as u32,
                                        &mut written,
                                        std::ptr::null_mut(),
                                    )
                                };
                                if wok == 0 || written == 0 {
                                    break;
                                }
                                sent += written as usize;
                            }
                        }
                    }
                    unsafe {
                        DisconnectNamedPipe(h);
                        CloseHandle(h);
                    }
                });
            }
        });
    }
}

#[cfg(windows)]
mod win_shell {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::{BOOL, Interface};
    use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, RPC_E_CHANGED_MODE, WPARAM};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::System::Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4};
    use windows::Win32::UI::Shell::{
        IFolderView, IPersistFolder2, IShellBrowser, IShellWindows, IWebBrowserApp, SHGetPathFromIDListW,
        ShellWindows, SID_STopLevelBrowser,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetClassNameW, GetDlgItem, GetForegroundWindow, GetWindowThreadProcessId,
        PostMessageW, SendMessageW, WM_COMMAND, WM_SETTEXT,
    };

    fn variant_i4(val: i32) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_I4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { lVal: val },
                }),
            },
        }
    }

    fn class_name(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let len = unsafe { GetClassNameW(hwnd, &mut buf) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }

    pub fn window_app_name(hwnd_raw: isize) -> String {
        let hwnd = HWND(hwnd_raw as _);
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return String::new();
        }
        let Ok(proc_h) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = unsafe {
            QueryFullProcessImageNameW(proc_h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut size)
        };
        let _ = unsafe { CloseHandle(proc_h) };
        if ok.is_err() || size == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..size as usize]);
        Path::new(&full)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or(full)
    }

    #[derive(Default)]
    struct DialogProbe {
        has_shell_view: bool,
        has_combo_or_edit: bool,
    }

    unsafe extern "system" fn probe_child(child: HWND, lparam: LPARAM) -> BOOL {
        let probe = &mut *(lparam.0 as *mut DialogProbe);
        let cls = class_name(child);
        if cls == "SHELLDLL_DefView" {
            probe.has_shell_view = true;
        } else if cls == "ComboBoxEx32" || cls == "Edit" {
            probe.has_combo_or_edit = true;
        }
        if probe.has_shell_view && probe.has_combo_or_edit {
            BOOL(0)
        } else {
            BOOL(1)
        }
    }

    fn detect_file_dialog(hwnd: HWND) -> Option<DialogContext> {
        let mut probe = DialogProbe::default();
        unsafe {
            let _ = EnumChildWindows(Some(hwnd), Some(probe_child), LPARAM((&mut probe as *mut DialogProbe).addr() as isize));
        }
        let has_1148 = unsafe { GetDlgItem(Some(hwnd), 1148) }.is_ok();
        let is_file_dialog = probe.has_shell_view && (probe.has_combo_or_edit || has_1148);
        is_file_dialog.then(|| DialogContext {
            app: window_app_name(hwnd.0 as isize),
            hwnd: hwnd.0 as isize,
            is_file_dialog: true,
        })
    }

    fn decode_file_url(url: &str) -> Option<PathBuf> {
        let rest = url.strip_prefix("file:///")?;
        let mut bytes = Vec::with_capacity(rest.len());
        let raw = rest.as_bytes();
        let mut i = 0;
        while i < raw.len() {
            if raw[i] == b'%' && i + 2 < raw.len() {
                if let Ok(hex) = std::str::from_utf8(&raw[i + 1..i + 3]) {
                    if let Ok(val) = u8::from_str_radix(hex, 16) {
                        bytes.push(val);
                        i += 3;
                        continue;
                    }
                }
            }
            bytes.push(raw[i]);
            i += 1;
        }
        let s = String::from_utf8(bytes).ok()?.replace('/', "\\");
        let p = PathBuf::from(s);
        p.is_dir().then_some(p)
    }

    fn explorer_folder_for(target: HWND) -> Option<PathBuf> {
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let need_uninit = com.is_ok();
        if com.is_err() && com != RPC_E_CHANGED_MODE {
            return None;
        }
        let found = (|| -> Option<PathBuf> {
            let windows: IShellWindows =
                unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) }.ok()?;
            let count = unsafe { windows.Count() }.ok()?;
            for i in 0..count {
                let idx = variant_i4(i);
                let Ok(disp) = (unsafe { windows.Item(&idx) }) else {
                    continue;
                };
                let Ok(app) = disp.cast::<IWebBrowserApp>() else {
                    continue;
                };
                let Ok(win_hwnd) = (unsafe { app.HWND() }) else {
                    continue;
                };
                if win_hwnd.0 != target.0 as isize {
                    continue;
                }
                // Try IShellBrowser -> IFolderView -> IPersistFolder2 -> SHGetPathFromIDListW
                if let Ok(sp) = app.cast::<IServiceProvider>() {
                    if let Ok(browser) = unsafe { sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) } {
                        if let Ok(view) = unsafe { browser.QueryActiveShellView() } {
                            if let Ok(fv) = view.cast::<IFolderView>() {
                                if let Ok(pf) = unsafe { fv.GetFolder::<IPersistFolder2>() } {
                                    if let Ok(pidl) = unsafe { pf.GetCurFolder() } {
                                        let mut buf = [0u16; 260];
                                        let ok = unsafe { SHGetPathFromIDListW(pidl, &mut buf) };
                                        unsafe { CoTaskMemFree(Some(pidl as *const _)) };
                                        if ok.as_bool() {
                                            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                                            let p = PathBuf::from(String::from_utf16_lossy(&buf[..end]));
                                            if p.is_dir() {
                                                return Some(p);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                // Fallback to LocationURL (handles standard filesystem folders cleanly)
                if let Ok(url) = unsafe { app.LocationURL() } {
                    if let Some(p) = decode_file_url(&url.to_string()) {
                        return Some(p);
                    }
                }
            }
            None
        })();
        if need_uninit {
            unsafe { CoUninitialize() };
        }
        found
    }

    pub fn foreground_context() -> ForegroundContext {
        let hwnd = unsafe { GetForegroundWindow() };
        if hwnd.0.is_null() {
            return ForegroundContext::default();
        }
        let cls = class_name(hwnd);
        let mut ctx = ForegroundContext {
            hwnd: hwnd.0 as isize,
            explorer_folder: None,
            file_dialog: None,
        };
        if cls == "#32770" {
            ctx.file_dialog = detect_file_dialog(hwnd);
        } else if cls == "CabinetWClass" || cls == "ExploreWClass" {
            ctx.explorer_folder = explorer_folder_for(hwnd);
        }
        ctx
    }

    unsafe extern "system" fn find_edit_child(child: HWND, lparam: LPARAM) -> BOOL {
        if class_name(child) == "Edit" {
            *(lparam.0 as *mut isize) = child.0 as isize;
            return BOOL(0);
        }
        BOOL(1)
    }

    fn resolve_edit_control(hwnd: HWND) -> Option<HWND> {
        for id in [1148, 1152] {
            if let Ok(ctrl) = unsafe { GetDlgItem(Some(hwnd), id) } {
                let cls = class_name(ctrl);
                if cls == "Edit" {
                    return Some(ctrl);
                }
                let mut found: isize = 0;
                unsafe {
                    let _ = EnumChildWindows(
                        Some(ctrl),
                        Some(find_edit_child),
                        LPARAM((&mut found as *mut isize).addr() as isize),
                    );
                }
                if found != 0 {
                    return Some(HWND(found as _));
                }
            }
        }
        None
    }

    pub fn inject_file_dialog(hwnd_raw: isize, path: &str) -> Result<(), String> {
        let hwnd = HWND(hwnd_raw as _);
        if hwnd.0.is_null() {
            return Err("Invalid dialog window handle".into());
        }
        let edit = resolve_edit_control(hwnd).ok_or("Could not find the file dialog's filename box")?;
        let wide: Vec<u16> = OsStr::new(path).encode_wide().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = SendMessageW(edit, WM_SETTEXT, Some(WPARAM(0)), Some(LPARAM(wide.as_ptr() as isize)));
            let ok_btn = GetDlgItem(Some(hwnd), 1).map(|h| h.0 as isize).unwrap_or(0);
            PostMessageW(Some(hwnd), WM_COMMAND, WPARAM(1), LPARAM(ok_btn))
                .map_err(|e| format!("Could not confirm file dialog: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(windows)]
mod win_thumb {
    use super::*;
    use windows::core::HSTRING;
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, SIZE};
    use windows::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, DIB_RGB_COLORS,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{
        IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_RESIZETOFIT, SIIGBF_THUMBNAILONLY,
    };

    pub fn shell_thumbnail(path: &Path, size: u32) -> Option<(usize, usize, Vec<u8>)> {
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let need_uninit = com.is_ok();
        if com.is_err() && com != RPC_E_CHANGED_MODE {
            return None;
        }
        let result = (|| -> Option<(usize, usize, Vec<u8>)> {
            let factory: IShellItemImageFactory =
                unsafe { SHCreateItemFromParsingName(&HSTRING::from(path.as_os_str()), None) }.ok()?;
            let s = size.clamp(16, 1024) as i32;
            let sz = SIZE { cx: s, cy: s };
            let hbm = unsafe { factory.GetImage(sz, SIIGBF_THUMBNAILONLY | SIIGBF_RESIZETOFIT) }
                .or_else(|_| unsafe { factory.GetImage(sz, SIIGBF_RESIZETOFIT) })
                .ok()?;

            let extracted = (|| -> Option<(usize, usize, Vec<u8>)> {
                let mut bm = BITMAP::default();
                let got = unsafe {
                    GetObjectW(
                        hbm.into(),
                        std::mem::size_of::<BITMAP>() as i32,
                        Some((&mut bm as *mut BITMAP).cast()),
                    )
                };
                if got == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
                    return None;
                }
                let (w, h) = (bm.bmWidth as usize, bm.bmHeight as usize);
                let mut bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: bm.bmWidth,
                        biHeight: -bm.bmHeight, // top-down
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bgra = vec![0u8; w.checked_mul(h)?.checked_mul(4)?];
                let hdc = unsafe { GetDC(None) };
                if hdc.0.is_null() {
                    return None;
                }
                let lines = unsafe {
                    GetDIBits(
                        hdc,
                        hbm,
                        0,
                        bm.bmHeight as u32,
                        Some(bgra.as_mut_ptr().cast()),
                        &mut bi,
                        DIB_RGB_COLORS,
                    )
                };
                unsafe { ReleaseDC(None, hdc) };
                if lines == 0 {
                    return None;
                }
                let mut rgb = Vec::with_capacity(w * h * 3);
                for px in bgra.chunks_exact(4) {
                    let (b, g, r, a) = (px[0], px[1], px[2], px[3]);
                    if a == 255 || a == 0 {
                        rgb.push(r);
                        rgb.push(g);
                        rgb.push(b);
                    } else {
                        let inv = (255 - a) as u16;
                        rgb.push((r as u16 + inv).min(255) as u8);
                        rgb.push((g as u16 + inv).min(255) as u8);
                        rgb.push((b as u16 + inv).min(255) as u8);
                    }
                }
                Some((w, h, rgb))
            })();
            unsafe {
                let _ = DeleteObject(hbm.into());
            }
            extracted
        })();
        if need_uninit {
            unsafe { CoUninitialize() };
        }
        result
    }
}

#[cfg(windows)]
mod win_drag {
    use super::*;
    use std::ffi::{c_void, OsStr};
    use std::mem::ManuallyDrop;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows::core::{BOOL, Error, GUID, HRESULT, Interface, IUnknown, Result as WinResult};
    use windows::Win32::Foundation::{
        DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC, DV_E_TYMED,
        E_NOINTERFACE, E_NOTIMPL, E_POINTER, HGLOBAL, POINT, S_FALSE, S_OK,
    };
    use windows::Win32::System::Com::{
        DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};
    use windows::Win32::System::Ole::{
        CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DoDragDrop, IDropSource, OleInitialize, OleUninitialize,
    };
    use windows::Win32::UI::Shell::DROPFILES;

    const MK_LBUTTON: u32 = 0x0001;

    fn build_hdrop_bytes(paths: &[String]) -> Vec<u8> {
        let header = DROPFILES {
            pFiles: std::mem::size_of::<DROPFILES>() as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        let mut wide = Vec::<u16>::new();
        for p in paths {
            wide.extend(OsStr::new(p).encode_wide());
            wide.push(0);
        }
        wide.push(0); // double-NUL terminator

        let mut buf = Vec::with_capacity(std::mem::size_of::<DROPFILES>() + wide.len() * 2);
        let hdr_bytes = unsafe {
            std::slice::from_raw_parts((&header as *const DROPFILES).cast::<u8>(), std::mem::size_of::<DROPFILES>())
        };
        buf.extend_from_slice(hdr_bytes);
        for u in wide {
            buf.extend_from_slice(&u.to_le_bytes());
        }
        buf
    }

    fn alloc_hglobal(bytes: &[u8]) -> WinResult<HGLOBAL> {
        unsafe {
            let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len())?;
            let ptr = GlobalLock(h);
            if ptr.is_null() {
                return Err(Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            let _ = GlobalUnlock(h);
            Ok(h)
        }
    }

    // Minimal COM IDataObject vtable matching the Windows ABI exactly without extra proc-macro crate deps.
    #[repr(C)]
    struct RawDataObjectVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
        get_data_here: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut STGMEDIUM) -> HRESULT,
        query_get_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC) -> HRESULT,
        get_canonical_format_etc: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *mut FORMATETC) -> HRESULT,
        set_data: unsafe extern "system" fn(*mut c_void, *const FORMATETC, *const STGMEDIUM, BOOL) -> HRESULT,
        enum_format_etc: unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> HRESULT,
        d_advise: unsafe extern "system" fn(*mut c_void, *const FORMATETC, u32, *mut c_void, *mut u32) -> HRESULT,
        d_unadvise: unsafe extern "system" fn(*mut c_void, u32) -> HRESULT,
        enum_d_advise: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    }

    #[repr(C)]
    struct RawDataObject {
        vtbl: *const RawDataObjectVtbl,
        refs: AtomicU32,
        bytes: Vec<u8>,
    }

    unsafe extern "system" fn do_qi(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        let iid = &*riid;
        if *iid == IUnknown::IID || *iid == IDataObject::IID {
            *ppv = this;
            do_add_ref(this);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn do_add_ref(this: *mut c_void) -> u32 {
        let obj = &*(this as *const RawDataObject);
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn do_release(this: *mut c_void) -> u32 {
        let obj = &*(this as *const RawDataObject);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut RawDataObject));
        }
        prev - 1
    }

    unsafe extern "system" fn do_get_data(this: *mut c_void, fmt_ptr: *const FORMATETC, out_ptr: *mut STGMEDIUM) -> HRESULT {
        if fmt_ptr.is_null() || out_ptr.is_null() {
            return E_POINTER;
        }
        let fmt = &*fmt_ptr;
        if fmt.cfFormat != CF_HDROP.0 {
            return DV_E_FORMATETC;
        }
        if (fmt.tymed & TYMED_HGLOBAL.0 as u32) == 0 {
            return DV_E_TYMED;
        }
        let obj = &*(this as *const RawDataObject);
        match alloc_hglobal(&obj.bytes) {
            Ok(h) => {
                out_ptr.write(STGMEDIUM {
                    tymed: TYMED_HGLOBAL.0 as u32,
                    u: STGMEDIUM_0 { hGlobal: h },
                    pUnkForRelease: ManuallyDrop::new(None),
                });
                S_OK
            }
            Err(e) => e.code(),
        }
    }

    unsafe extern "system" fn do_get_data_here(_: *mut c_void, _: *const FORMATETC, _: *mut STGMEDIUM) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn do_query_get_data(_: *mut c_void, fmt_ptr: *const FORMATETC) -> HRESULT {
        let Some(fmt) = fmt_ptr.as_ref() else {
            return DV_E_FORMATETC;
        };
        if fmt.cfFormat == CF_HDROP.0 && fmt.dwAspect == DVASPECT_CONTENT.0 && (fmt.tymed & TYMED_HGLOBAL.0 as u32) != 0 {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }

    unsafe extern "system" fn do_get_canonical(_: *mut c_void, _: *const FORMATETC, _: *mut FORMATETC) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn do_set_data(_: *mut c_void, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn do_enum_format_etc(_: *mut c_void, _: u32, _: *mut *mut c_void) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn do_d_advise(_: *mut c_void, _: *const FORMATETC, _: u32, _: *mut c_void, _: *mut u32) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn do_d_unadvise(_: *mut c_void, _: u32) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn do_enum_d_advise(_: *mut c_void, _: *mut *mut c_void) -> HRESULT {
        S_FALSE
    }

    static DATA_OBJECT_VTBL: RawDataObjectVtbl = RawDataObjectVtbl {
        query_interface: do_qi,
        add_ref: do_add_ref,
        release: do_release,
        get_data: do_get_data,
        get_data_here: do_get_data_here,
        query_get_data: do_query_get_data,
        get_canonical_format_etc: do_get_canonical,
        set_data: do_set_data,
        enum_format_etc: do_enum_format_etc,
        d_advise: do_d_advise,
        d_unadvise: do_d_unadvise,
        enum_d_advise: do_enum_d_advise,
    };

    // Minimal COM IDropSource vtable (avoids requiring Win32_System_SystemServices feature flag).
    #[repr(C)]
    struct RawDropSourceVtbl {
        query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
        release: unsafe extern "system" fn(*mut c_void) -> u32,
        query_continue_drag: unsafe extern "system" fn(*mut c_void, BOOL, u32) -> HRESULT,
        give_feedback: unsafe extern "system" fn(*mut c_void, DROPEFFECT) -> HRESULT,
    }

    #[repr(C)]
    struct RawDropSource {
        vtbl: *const RawDropSourceVtbl,
        refs: AtomicU32,
    }

    unsafe extern "system" fn ds_qi(this: *mut c_void, riid: *const GUID, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() || riid.is_null() {
            return E_POINTER;
        }
        let iid = &*riid;
        if *iid == IUnknown::IID || *iid == IDropSource::IID {
            *ppv = this;
            ds_add_ref(this);
            S_OK
        } else {
            *ppv = std::ptr::null_mut();
            E_NOINTERFACE
        }
    }

    unsafe extern "system" fn ds_add_ref(this: *mut c_void) -> u32 {
        let obj = &*(this as *const RawDropSource);
        obj.refs.fetch_add(1, Ordering::Relaxed) + 1
    }

    unsafe extern "system" fn ds_release(this: *mut c_void) -> u32 {
        let obj = &*(this as *const RawDropSource);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            drop(Box::from_raw(this as *mut RawDropSource));
        }
        prev - 1
    }

    unsafe extern "system" fn ds_query_continue(_: *mut c_void, escape_pressed: BOOL, key_state: u32) -> HRESULT {
        if escape_pressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (key_state & MK_LBUTTON) == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    unsafe extern "system" fn ds_give_feedback(_: *mut c_void, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }

    static DROP_SOURCE_VTBL: RawDropSourceVtbl = RawDropSourceVtbl {
        query_interface: ds_qi,
        add_ref: ds_add_ref,
        release: ds_release,
        query_continue_drag: ds_query_continue,
        give_feedback: ds_give_feedback,
    };

    pub fn drag_files_out(paths: &[String]) -> Result<(), String> {
        let existing: Vec<String> = paths
            .iter()
            .filter(|p| Path::new(p).exists())
            .cloned()
            .collect();
        if existing.is_empty() {
            return Err("No existing files to drag".into());
        }
        let ole = unsafe { OleInitialize(None) };
        let need_uninit = ole.is_ok();
        let data_ptr = Box::into_raw(Box::new(RawDataObject {
            vtbl: &DATA_OBJECT_VTBL,
            refs: AtomicU32::new(1),
            bytes: build_hdrop_bytes(&existing),
        }));
        let source_ptr = Box::into_raw(Box::new(RawDropSource {
            vtbl: &DROP_SOURCE_VTBL,
            refs: AtomicU32::new(1),
        }));
        let data: IDataObject = unsafe { IDataObject::from_raw(data_ptr.cast()) };
        let source: IDropSource = unsafe { IDropSource::from_raw(source_ptr.cast()) };
        let mut effect = DROPEFFECT(0);
        let hr = unsafe { DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect) };
        drop(source);
        drop(data);
        if need_uninit {
            unsafe { OleUninitialize() };
        }
        if hr == DRAGDROP_S_DROP || hr == DRAGDROP_S_CANCEL || hr.is_ok() {
            Ok(())
        } else {
            Err(format!("DoDragDrop failed ({hr:?})"))
        }
    }
}
