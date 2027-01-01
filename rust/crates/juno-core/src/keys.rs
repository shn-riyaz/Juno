//! API keys in Windows Credential Manager (the macOS Keychain on a Mac), where the Python app's keyring keeps them (service 'Juno', the old
//! service 'Alfred' read as a fallback). ``put`` and ``delete`` write them as keyring does, so both apps share them.
//!
//! keyring's Windows backend stores a generic credential whose target is the service name when it holds the only
//! user, else '<user>@<service>'; the secret is UTF-16.

const SERVICE: &str = "Juno";
const OLD_SERVICE: &str = "Alfred";

#[cfg(windows)]
fn read(target: &str) -> Option<(String, String)> {
    use windows_sys::Win32::Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC};
    let wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    let mut found: *mut CREDENTIALW = std::ptr::null_mut();
    // SAFETY: CredReadW fills ``found`` with a credential that CredFree releases; it is read before that.
    unsafe {
        if CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) == 0 || found.is_null() {
            return None;
        }
        let credential = &*found;
        let user = if credential.UserName.is_null() {
            String::new()
        } else {
            let mut n = 0;
            while *credential.UserName.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(credential.UserName, n))
        };
        let secret = if credential.CredentialBlob.is_null() || credential.CredentialBlobSize == 0 {
            String::new()
        } else {
            let blob = std::slice::from_raw_parts(credential.CredentialBlob, credential.CredentialBlobSize as usize);
            let units: Vec<u16> = blob.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
            String::from_utf16_lossy(&units)
        };
        CredFree(found as _);
        Some((user, secret))
    }
}

#[cfg(not(windows))]
fn read(_target: &str) -> Option<(String, String)> {
    None
}

fn get_from(service: &str, name: &str) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        return keychain::get(service, name).filter(|s| !s.is_empty());
    }
    #[allow(unreachable_code)]
    match read(service) {
        Some((user, secret)) if user == name => Some(secret),
        _ => read(&format!("{name}@{service}")).map(|(_, secret)| secret),
    }
    .filter(|s| !s.is_empty())
}

/// The key saved under ``name`` ('anthropic', 'openai', 'compatible'), or ''.
pub fn get(name: &str) -> String {
    get_from(SERVICE, name).or_else(|| get_from(OLD_SERVICE, name)).unwrap_or_default()
}

pub fn has(name: &str) -> bool {
    !get(name).is_empty()
}

#[cfg(windows)]
fn write(target: &str, user: &str, secret: &str) -> Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{CredWriteW, CREDENTIALW, CRED_PERSIST_ENTERPRISE, CRED_TYPE_GENERIC};
    let wide = |t: &str| t.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let (mut target, mut user, mut comment) = (wide(target), wide(user), wide("Stored using python-keyring"));
    let mut blob: Vec<u8> = secret.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    // SAFETY: every pointer refers to a buffer that outlives the call.
    unsafe {
        let mut credential: CREDENTIALW = std::mem::zeroed();
        credential.Type = CRED_TYPE_GENERIC;
        credential.TargetName = target.as_mut_ptr();
        credential.UserName = user.as_mut_ptr();
        credential.Comment = comment.as_mut_ptr();
        credential.CredentialBlobSize = blob.len() as u32;
        credential.CredentialBlob = blob.as_mut_ptr();
        credential.Persist = CRED_PERSIST_ENTERPRISE;
        if CredWriteW(&credential, 0) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

#[cfg(not(windows))]
fn write(_target: &str, _user: &str, _secret: &str) -> Result<(), String> {
    Err("no credential store on this system".into())
}

#[cfg(windows)]
fn remove(target: &str) {
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    let wide: Vec<u16> = target.encode_utf16().chain(Some(0)).collect();
    // SAFETY: a NUL-terminated name; a missing credential is not an error here.
    unsafe {
        CredDeleteW(wide.as_ptr(), CRED_TYPE_GENERIC, 0);
    }
}

#[cfg(not(windows))]
fn remove(_target: &str) {}

/// Stores ``value`` under ``name`` (empty: removes it), as keyring's set_password does: the credential named after the
/// service holds the newest key, and one it held for another name moves to '<name>@<service>'.
pub fn put(name: &str, value: &str) -> Result<(), String> {
    if value.trim().is_empty() {
        delete(name);
        return Ok(());
    }
    put_in(SERVICE, name, value)
}

/// ``put`` under another service (the parity check uses a scratch one, never Juno's).
pub fn put_in(service: &str, name: &str, value: &str) -> Result<(), String> {
    let value = value.trim();
    if value.is_empty() {
        delete_in(&[service], name);
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        return keychain::set(service, name, value).map_err(saving);
    }
    #[allow(unreachable_code)]
    if let Some((user, secret)) = read(service) {
        // as keyring does, even when it is the same name
        write(&format!("{user}@{service}"), &user, &secret).map_err(saving)?;
    }
    write(service, name, value).map_err(saving)
}

/// The key under ``name`` in ``service`` (the parity check), or ''.
pub fn get_in(service: &str, name: &str) -> String {
    get_from(service, name).unwrap_or_default()
}

fn saving(error: String) -> String {
    let store = if cfg!(target_os = "macos") { "the macOS Keychain" } else { "Windows Credential Manager" };
    format!("Couldn’t save the key in {store}: {error}")
}

/// Removes the key saved under ``name``, under Juno and under Alfred (keyring's delete_password, quietly).
pub fn delete(name: &str) {
    delete_in(&[SERVICE, OLD_SERVICE], name);
}

pub fn delete_in(services: &[&str], name: &str) {
    #[cfg(target_os = "macos")]
    {
        for &service in services {
            keychain::delete(service, name);
        }
        return;
    }
    #[allow(unreachable_code)]
    for &service in services {
        let compound = format!("{name}@{service}");
        for target in [service, compound.as_str()] {
            if read(target).is_some_and(|(user, _)| user == name) {
                remove(target);
            }
        }
    }
}

/// The macOS Keychain through the Security framework, so a key never shows up in another program's view of the
/// command line. The item is the one Python's keyring keeps: service 'Juno', account '<name>'.
#[cfg(target_os = "macos")]
mod keychain {
    use security_framework::passwords::{delete_generic_password, get_generic_password, set_generic_password};

    pub fn get(service: &str, name: &str) -> Option<String> {
        let bytes = get_generic_password(service, name).ok()?;
        Some(String::from_utf8_lossy(&bytes).trim_end_matches('\n').to_string())
    }

    pub fn set(service: &str, name: &str, secret: &str) -> Result<(), String> {
        set_generic_password(service, name, secret.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn delete(service: &str, name: &str) {
        let _ = delete_generic_password(service, name);
    }
}
