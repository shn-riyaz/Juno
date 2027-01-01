//! The macOS side of what `win_native.rs` and the Windows branches of the other modules do: process identity, memory,
//! disk space, power state, the AI-tool consent dialog and the programs that are running.

use std::path::Path;
use std::process::{Command, Stdio};

/// When the process started, in microseconds since the epoch (with its pid this names one process for good), or None
/// when it isn't running.
pub fn process_created(pid: u32) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        // SAFETY: the buffer is a proc_bsdinfo and its size is passed alongside.
        let got = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, &mut info as *mut _ as *mut libc::c_void, size) };
        if got != size {
            return None;
        }
        // A zombie has ended; it only waits for its parent to collect it.
        if info.pbi_status == libc::SZOMB {
            return None;
        }
        Some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
    }
    #[cfg(not(target_os = "macos"))]
    {
        Path::new(&format!("/proc/{pid}")).exists().then_some(0)
    }
}

/// Physical memory in MiB.
pub fn total_memory_mib() -> Option<u64> {
    if let Some(mib) = std::env::var("JUNO_TEST_MEMORY_MIB").ok().and_then(|v| v.parse().ok()) {
        return Some(mib); // lets a test act as a smaller Mac
    }
    #[cfg(target_os = "macos")]
    {
        let mut bytes: u64 = 0;
        let mut size = std::mem::size_of::<u64>();
        let name = std::ffi::CString::new("hw.memsize").ok()?;
        // SAFETY: bytes and size describe one u64.
        let ok = unsafe { libc::sysctlbyname(name.as_ptr(), &mut bytes as *mut _ as *mut libc::c_void, &mut size, std::ptr::null_mut(), 0) };
        (ok == 0).then(|| bytes >> 20)
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// Free bytes for this user on the volume that holds `path`; everything when it can't be read.
pub fn free_space_at(path: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c_path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return u64::MAX };
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: c_path is NUL-terminated and stat is a statvfs.
    if unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) } != 0 {
        return u64::MAX;
    }
    (stat.f_bavail as u64).saturating_mul(stat.f_frsize as u64)
}

/// True only when the Mac says it runs on battery; unknown counts as mains power. `JUNO_TEST_POWER=battery|ac` overrides
/// it for tests.
pub fn on_battery() -> bool {
    match std::env::var("JUNO_TEST_POWER").as_deref() {
        Ok("battery") => return true,
        Ok("ac") => return false,
        _ => {}
    }
    let Ok(out) = Command::new("/usr/bin/pmset").args(["-g", "batt"]).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).contains("'Battery Power'")
}

/// The AI-tool question as a macOS dialog: "Don't Allow" is the default and it gives up after 120 seconds (juno/macdialog.py).
/// Some(true) allowed, Some(false) refused, None when it could not be shown or nobody answered.
pub fn ask_tool(name: &str) -> Option<bool> {
    if let Ok(answer) = std::env::var("JUNO_TEST_CONSENT") {
        return match answer.as_str() {
            "allow" => Some(true),
            "refuse" => Some(false),
            _ => None,
        };
    }
    let text = format!("{name} wants to search your files through Juno and read passages from them.").replace(['\\', '"'], " ");
    let script = format!(
        "display dialog \"{text}\" with title \"Juno\" buttons {{\"Don't Allow\", \"Allow\"}} default button \"Don't Allow\" with icon caution giving up after 120"
    );
    let out = Command::new("/usr/bin/osascript").args(["-e", &script]).stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return String::from_utf8_lossy(&out.stderr).contains("User canceled").then_some(false);
    }
    let said = String::from_utf8_lossy(&out.stdout);
    if said.contains("gave up:true") {
        return None;
    }
    Some(said.contains("button returned:Allow"))
}

/// Full paths (lower case) of the programs running, as far as this user can see them.
pub fn running_programs() -> Vec<String> {
    let Ok(out) = Command::new("/bin/ps").args(["-axo", "comm="]).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
        return vec![];
    };
    String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect()
}

/// The `juno-rs` that can guard a server (`juno-rs guard OWNER PROGRAM ARGS…`): JUNO_RS, or the one beside this program.
pub fn guard_program() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("JUNO_RS").map(std::path::PathBuf::from) {
        return path.is_file().then_some(path);
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("juno-rs"), dir.parent()?.join("juno-rs")].into_iter().find(|p| p.is_file())
}

static TERMINATED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn on_terminate(_signal: libc::c_int) {
    TERMINATED.store(true, std::sync::atomic::Ordering::SeqCst);
}

/// Runs `program` and ends it when `owner` is gone or this guard is told to stop; returns the program's exit code.
pub fn guard(owner: u32, program: &str, args: &[String]) -> i32 {
    use std::sync::atomic::Ordering;
    let started = process_created(owner);
    // SAFETY: the handler only sets a flag.
    unsafe {
        libc::signal(libc::SIGTERM, on_terminate as usize);
        libc::signal(libc::SIGINT, on_terminate as usize);
        libc::signal(libc::SIGHUP, on_terminate as usize);
    }
    let mut child = match Command::new(program).args(args).spawn() {
        Ok(child) => child,
        Err(error) => {
            eprintln!("could not start {program}: {error}");
            return 127;
        }
    };
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return status.code().unwrap_or(1);
        }
        // the owner is gone when its pid has no process or belongs to a newer one
        if TERMINATED.load(Ordering::SeqCst) || started.is_none() || process_created(owner) != started {
            end_gracefully(&mut child);
            let _ = child.kill();
            let _ = child.wait();
            return 0;
        }
        std::thread::sleep(std::time::Duration::from_millis(150));
    }
}

/// Asks a child to stop (SIGTERM) and waits up to three seconds for it to do so.
pub fn end_gracefully(child: &mut std::process::Child) {
    // SAFETY: a plain signal to a process this one started.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
    }
    for _ in 0..30 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

// ------------------------------------------------------------------ staying out of the way

/// Background quality of service for the calling thread only (never the whole process, which would slow searching):
/// efficiency cores, low CPU and disk priority. Off puts the thread back to the default class.
pub fn set_thread_background(on: bool) {
    #[cfg(target_os = "macos")]
    {
        extern "C" {
            fn setiopolicy_np(iotype: libc::c_int, scope: libc::c_int, policy: libc::c_int) -> libc::c_int;
        }
        const IOPOL_TYPE_DISK: libc::c_int = 0;
        const IOPOL_SCOPE_THREAD: libc::c_int = 2;
        const IOPOL_DEFAULT: libc::c_int = 0;
        const IOPOL_THROTTLE: libc::c_int = 3;
        let class = if on { libc::qos_class_t::QOS_CLASS_BACKGROUND } else { libc::qos_class_t::QOS_CLASS_DEFAULT };
        // SAFETY: both calls only change the calling thread's own scheduling.
        unsafe {
            libc::pthread_set_qos_class_self_np(class, 0);
            setiopolicy_np(IOPOL_TYPE_DISK, IOPOL_SCOPE_THREAD, if on { IOPOL_THROTTLE } else { IOPOL_DEFAULT });
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = on;
}

/// The QoS class of the calling thread (for tests).
#[cfg(target_os = "macos")]
pub fn thread_qos() -> u32 {
    let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
    let mut priority = 0;
    // SAFETY: plain out-parameters.
    unsafe {
        libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut priority);
    }
    class as u32
}

/// Why background work should wait now: "fullscreen" when an app covers a whole display, "call" when a microphone is
/// in use (macOS does not say which app), or None. JUNO_TEST_BUSY overrides it for tests.
pub fn user_busy_reason() -> Option<&'static str> {
    match std::env::var("JUNO_TEST_BUSY").as_deref() {
        Ok("fullscreen") => return Some("fullscreen"),
        Ok("call") => return Some("call"),
        Ok("none") => return None,
        _ => {}
    }
    #[cfg(target_os = "macos")]
    {
        if fullscreen_app() {
            return Some("fullscreen");
        }
        if microphone_in_use() {
            return Some("call");
        }
    }
    None
}

/// True when another program's normal window covers a whole display (a full-screen app or a presentation).
#[cfg(target_os = "macos")]
fn fullscreen_app() -> bool {
    use core_foundation::base::{CFType, TCFType};
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::number::CFNumber;
    use core_foundation::string::CFString;
    use core_graphics::display::CGDisplay;
    use core_graphics::window::{copy_window_info, kCGNullWindowID, kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly};

    let Ok(displays) = CGDisplay::active_displays() else { return false };
    let screens: Vec<(f64, f64)> = displays.iter().map(|id| CGDisplay::new(*id).bounds()).map(|b| (b.size.width, b.size.height)).collect();
    let Some(windows) = copy_window_info(kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID) else {
        return false;
    };
    let me = std::process::id() as i64;
    let number = |dict: &CFDictionary<CFString, CFType>, key: &str| -> Option<f64> {
        dict.find(CFString::new(key)).and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_f64())
    };
    for item in windows.iter() {
        // SAFETY: each element of the window list is a dictionary.
        let dict: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_get_rule(*item as _) };
        if number(&dict, "kCGWindowLayer") != Some(0.0) || number(&dict, "kCGWindowOwnerPID").map(|p| p as i64) == Some(me) {
            continue;
        }
        let Some(bounds) = dict.find(CFString::new("kCGWindowBounds")).and_then(|v| v.downcast::<CFDictionary>()) else { continue };
        let side = |key: &str| -> Option<f64> {
            // SAFETY: the bounds dictionary holds CFNumbers under Width and Height.
            let bounds: CFDictionary<CFString, CFType> = unsafe { CFDictionary::wrap_under_get_rule(bounds.as_concrete_TypeRef()) };
            bounds.find(CFString::new(key)).and_then(|v| v.downcast::<CFNumber>()).and_then(|n| n.to_f64())
        };
        if let (Some(w), Some(h)) = (side("Width"), side("Height")) {
            if screens.iter().any(|(sw, sh)| (w - sw).abs() < 1.0 && (h - sh).abs() < 1.0) {
                return true;
            }
        }
    }
    false
}

/// Whether the default microphone is running for any program (CoreAudio's "is running somewhere").
#[cfg(target_os = "macos")]
fn microphone_in_use() -> bool {
    #[repr(C)]
    struct Address {
        selector: u32,
        scope: u32,
        element: u32,
    }
    #[link(name = "CoreAudio", kind = "framework")]
    extern "C" {
        fn AudioObjectGetPropertyData(object: u32, address: *const Address, qualifier_size: u32, qualifier: *const libc::c_void, size: *mut u32, data: *mut libc::c_void) -> i32;
    }
    const SYSTEM_OBJECT: u32 = 1;
    const fn four(code: &[u8; 4]) -> u32 {
        u32::from_be_bytes(*code)
    }
    let global = four(b"glob");
    let default_input = Address { selector: four(b"dIn "), scope: global, element: 0 };
    let mut device: u32 = 0;
    let mut size = 4u32;
    // SAFETY: each call gets an out-buffer of the size it is told.
    unsafe {
        if AudioObjectGetPropertyData(SYSTEM_OBJECT, &default_input, 0, std::ptr::null(), &mut size, &mut device as *mut _ as *mut _) != 0 || device == 0 {
            return false;
        }
        let running = Address { selector: four(b"gone"), scope: global, element: 0 };
        let mut on: u32 = 0;
        let mut size = 4u32;
        AudioObjectGetPropertyData(device, &running, 0, std::ptr::null(), &mut size, &mut on as *mut _ as *mut _) == 0 && on != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_has_a_start_time_and_a_dead_one_has_none() {
        let me = std::process::id();
        let first = process_created(me).expect("running process");
        assert_eq!(process_created(me), Some(first));
        assert!(first > 1_600_000_000_000_000);
        let mut child = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        assert!(process_created(pid).is_some());
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(process_created(pid), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn background_is_for_one_thread_only() {
        let before = thread_qos();
        let inside = std::thread::spawn(|| {
            set_thread_background(true);
            let during = thread_qos();
            set_thread_background(false);
            (during, thread_qos())
        })
        .join()
        .unwrap();
        assert_eq!(inside.0, libc::qos_class_t::QOS_CLASS_BACKGROUND as u32);
        assert_eq!(inside.1, libc::qos_class_t::QOS_CLASS_DEFAULT as u32);
        assert_eq!(thread_qos(), before, "the calling thread is untouched");
    }

    #[test]
    fn busy_checks_run_and_tests_can_force_them() {
        let _ = user_busy_reason(); // the real checks must not crash
        std::env::set_var("JUNO_TEST_BUSY", "fullscreen");
        assert_eq!(user_busy_reason(), Some("fullscreen"));
        std::env::remove_var("JUNO_TEST_BUSY");
    }

    #[test]
    fn memory_and_space_are_read() {
        assert!(total_memory_mib().unwrap() >= 1024);
        assert!(free_space_at(&std::env::temp_dir()) > 0);
    }
}
