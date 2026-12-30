//! Telling that Windows blocked llama-server.exe: Smart App Control (it stops programs that are neither signed nor known
//! to Microsoft) or another application control policy, such as a company's. Windows says so with its own error codes,
//! when the program is started or, for one of its DLLs, as the program's exit code.

use std::process::ExitStatus;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    /// Smart App Control is on.
    SmartAppControl,
    /// Another policy: a work or school PC's rules, usually.
    Policy,
}

impl std::fmt::Display for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Block::SmartAppControl => "Smart App Control blocked the search engine (llama-server.exe)",
            Block::Policy => "Windows blocked the search engine (llama-server.exe)",
        })
    }
}

/// ERROR_SYSTEM_INTEGRITY_… (winerror.h) and ERROR_ACCESS_DISABLED_BY_POLICY.
fn error_is_block(code: i32) -> bool {
    matches!(code, 1260 | 4550..=4559 | 4580..=4583)
}

/// STATUS_SYSTEM_INTEGRITY_… (ntstatus.h): the exit code of a program one of whose DLLs was blocked.
fn status_is_block(code: i32) -> bool {
    matches!(code as u32, 0xC0E9_0001..=0xC0E9_000E)
}

fn named(smart_app_control: bool) -> Block {
    if smart_app_control { Block::SmartAppControl } else { Block::Policy }
}

/// Whether starting the engine failed because Windows blocked it.
pub fn from_error(error: &std::io::Error) -> Option<Block> {
    error.raw_os_error().filter(|c| cfg!(windows) && error_is_block(*c)).map(|_| named(smart_app_control_on()))
}

/// Whether the engine, which stopped while starting, was blocked. The DLLs it computes with are loaded later, and a
/// blocked one only leaves ``log`` saying that none was: that counts while Smart App Control is on.
pub fn from_exit(status: Option<ExitStatus>, log: &str) -> Option<Block> {
    let code = status.and_then(|s| s.code()).filter(|_| cfg!(windows))?;
    let on = smart_app_control_on();
    (status_is_block(code) || (on && log.contains("no backends are loaded"))).then(|| named(on))
}

/// Smart App Control's state: on (not its evaluation, which blocks nothing). JUNO_SMART_APP_CONTROL=1 or 0 stands in for
/// Windows' answer (for trying the alert).
pub fn smart_app_control_on() -> bool {
    match std::env::var("JUNO_SMART_APP_CONTROL").as_deref() {
        Ok("1") => return true,
        Ok("0") => return false,
        _ => {}
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD};
        let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
        let (key, value) = (wide(r"SYSTEM\CurrentControlSet\Control\CI\Policy"), wide("VerifiedAndReputablePolicyState"));
        let (mut data, mut size) = (0u32, 4u32);
        // SAFETY: the strings end in 0, and data has room for the DWORD asked for
        let result = unsafe {
            RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), value.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut data as *mut u32).cast(), &mut size)
        };
        result == 0 && data == 1
    }
    #[cfg(not(windows))]
    false
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::process::ExitStatusExt;

    #[test]
    fn windows_codes_for_a_block() {
        let error = |code| from_error(&std::io::Error::from_raw_os_error(code)).is_some();
        assert!(error(4551) && error(4556) && error(4581) && error(1260));
        assert!(!error(2) && !error(5) && !error(193) && !error(225)); // not found, denied, not a program, a virus
        let exit = |code: u32| from_exit(Some(ExitStatus::from_raw(code)), "").is_some();
        assert!(exit(0xC0E9_0002) && exit(0xC0E9_000C));
        assert!(!exit(0) && !exit(1) && !exit(0xC000_0005) && !exit(0xC000_0135)); // fine, failed, crashed, a DLL is missing
        assert!(from_exit(None, "").is_none());
    }
}
