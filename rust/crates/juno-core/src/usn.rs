//! Has anything changed in the tracked folders since the last complete indexing run? NTFS keeps a journal of every change
//! on a drive; reading it takes no administrator rights (FSCTL_READ_UNPRIVILEGED_USN_JOURNAL) and far less work than
//! listing every folder. Used for the catch-up when Juno starts.
//!
//! Only a clear "nothing changed" counts. A journal that was reset or has dropped the records since then, a drive
//! without one (a network folder, FAT), a folder that can't be looked up any more: each means "look properly".

use std::path::{Path, PathBuf};

/// Where a drive's journal stood: "volume|journal id|next record".
pub fn mark(roots: &[PathBuf]) -> Option<String> {
    #[cfg(windows)]
    {
        win::mark(roots)
    }
    #[cfg(not(windows))]
    {
        let _ = roots;
        None
    }
}

/// True when the journals show that nothing under ``roots`` changed since ``mark``. ``ignore``: folders whose changes
/// don't count (Juno's own data).
pub fn unchanged_since(mark: &str, roots: &[PathBuf], ignore: &[PathBuf]) -> bool {
    #[cfg(windows)]
    {
        win::unchanged_since(mark, roots, ignore).unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        let _ = (mark, roots, ignore);
        false
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::collections::{BTreeMap, HashMap};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ExtendedFileIdType, GetFinalPathNameByHandleW, GetVolumePathNameW, OpenFileById, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_ID_DESCRIPTOR_0, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_TRAVERSE, OPEN_EXISTING, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::Ioctl::{
        FSCTL_QUERY_USN_JOURNAL, FSCTL_READ_UNPRIVILEGED_USN_JOURNAL, READ_USN_JOURNAL_DATA_V1, USN_JOURNAL_DATA_V0, USN_RECORD_V3,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    use crate::watcher::matters;

    /// More than this many changes: listing the folders is as quick.
    const MAX_RECORDS: usize = 400_000;
    const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn volume_of(path: &Path) -> Option<PathBuf> {
        let mut buffer = [0u16; 1024];
        let ok = unsafe { GetVolumePathNameW(wide(path).as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) };
        let end = buffer.iter().position(|c| *c == 0)?;
        (ok != 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buffer[..end])))
    }

    /// The drive itself ("\\.\C:"), opened with no more than the right to pass through it.
    fn open_volume(volume: &Path) -> Option<Handle> {
        let text = volume.to_string_lossy();
        let drive = text.trim_end_matches('\\');
        if drive.len() != 2 || !drive.ends_with(':') {
            return None; // a network share or a mounted folder
        }
        let name: Vec<u16> = format!(r"\\.\{drive}").encode_utf16().chain(Some(0)).collect();
        let handle =
            unsafe { CreateFileW(name.as_ptr(), FILE_TRAVERSE | SYNCHRONIZE, SHARE, std::ptr::null(), OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS, std::ptr::null_mut()) };
        (handle != INVALID_HANDLE_VALUE).then_some(Handle(handle))
    }

    fn query(volume: &Handle) -> Option<USN_JOURNAL_DATA_V0> {
        let mut data: USN_JOURNAL_DATA_V0 = unsafe { std::mem::zeroed() };
        let mut got = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                volume.0,
                FSCTL_QUERY_USN_JOURNAL,
                std::ptr::null(),
                0,
                (&mut data as *mut USN_JOURNAL_DATA_V0).cast(),
                std::mem::size_of::<USN_JOURNAL_DATA_V0>() as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(data)
    }

    fn volumes(roots: &[PathBuf]) -> Option<BTreeMap<String, PathBuf>> {
        roots.iter().map(|r| volume_of(r).map(|v| (v.to_string_lossy().to_uppercase(), v))).collect()
    }

    pub fn mark(roots: &[PathBuf]) -> Option<String> {
        let mut parts = vec![];
        for (name, volume) in volumes(roots)? {
            let data = query(&open_volume(&volume)?)?;
            parts.push(format!("{name}|{}|{}", data.UsnJournalID, data.NextUsn));
        }
        (!parts.is_empty()).then(|| parts.join("\n"))
    }

    fn folder_of(volume: &Handle, id: [u8; 16]) -> Option<PathBuf> {
        let wanted = FILE_ID_DESCRIPTOR {
            dwSize: std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32,
            Type: ExtendedFileIdType,
            Anonymous: FILE_ID_DESCRIPTOR_0 { ExtendedFileId: FILE_ID_128 { Identifier: id } },
        };
        let handle = unsafe { OpenFileById(volume.0, &wanted, FILE_READ_ATTRIBUTES, SHARE, std::ptr::null(), FILE_FLAG_BACKUP_SEMANTICS) };
        if handle == INVALID_HANDLE_VALUE {
            return None;
        }
        let handle = Handle(handle);
        let mut buffer = vec![0u16; 2048];
        let length = unsafe { GetFinalPathNameByHandleW(handle.0, buffer.as_mut_ptr(), buffer.len() as u32, 0) } as usize;
        if length == 0 || length >= buffer.len() {
            return None;
        }
        Some(dunce::simplified(Path::new(&std::ffi::OsString::from_wide(&buffer[..length]))).to_path_buf())
    }

    pub fn unchanged_since(mark: &str, roots: &[PathBuf], ignore: &[PathBuf]) -> Option<bool> {
        let marks: HashMap<&str, (u64, i64)> = mark
            .lines()
            .filter_map(|l| {
                let mut parts = l.split('|');
                Some((parts.next()?, (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?)))
            })
            .collect();
        let volumes = volumes(roots)?;
        if marks.len() != volumes.len() {
            return None;
        }
        let mut records = 0usize;
        let mut buffer = vec![0u64; 32 * 1024]; // 256 KiB, aligned for the records
        for (name, path) in volumes {
            let (journal, from) = *marks.get(name.as_str())?;
            let volume = open_volume(&path)?;
            let now = query(&volume)?;
            if now.UsnJournalID != journal || from < now.FirstUsn || from > now.NextUsn {
                return None; // another journal, or the records since then are gone
            }
            let mut folders: HashMap<[u8; 16], Option<PathBuf>> = HashMap::new();
            let mut start = from;
            while start < now.NextUsn {
                let ask = READ_USN_JOURNAL_DATA_V1 {
                    StartUsn: start,
                    ReasonMask: u32::MAX,
                    ReturnOnlyOnClose: 0,
                    Timeout: 0,
                    BytesToWaitFor: 0,
                    UsnJournalID: journal,
                    MinMajorVersion: 3,
                    MaxMajorVersion: 3,
                };
                let mut got = 0u32;
                let ok = unsafe {
                    DeviceIoControl(
                        volume.0,
                        FSCTL_READ_UNPRIVILEGED_USN_JOURNAL,
                        (&ask as *const READ_USN_JOURNAL_DATA_V1).cast(),
                        std::mem::size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                        buffer.as_mut_ptr().cast(),
                        (buffer.len() * 8) as u32,
                        &mut got,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 || got < 8 {
                    return None;
                }
                let next = buffer[0] as i64;
                let bytes: &[u8] = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), got as usize) };
                let mut at = 8usize;
                while at + std::mem::size_of::<USN_RECORD_V3>() <= bytes.len() {
                    let record: USN_RECORD_V3 = unsafe { std::ptr::read_unaligned(bytes[at..].as_ptr().cast()) };
                    let length = record.RecordLength as usize;
                    if length == 0 || at + length > bytes.len() {
                        return None;
                    }
                    records += 1;
                    if records > MAX_RECORDS {
                        return None;
                    }
                    let (offset, size) = (at + record.FileNameOffset as usize, record.FileNameLength as usize);
                    let raw = bytes.get(offset..offset + size)?;
                    let file = String::from_utf16_lossy(&raw.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>());
                    let id = record.ParentFileReferenceNumber.Identifier;
                    let folder = folders.entry(id).or_insert_with(|| folder_of(&volume, id));
                    match folder {
                        Some(folder) => {
                            if matters(&folder.join(&file), roots, ignore) {
                                return Some(false);
                            }
                        }
                        // a folder that is gone, or that this user may not see. Whether it was a tracked one can't be
                        // told, but taking a folder away is itself a change in the folder above it, which is seen here.
                        None => {}
                    }
                    at += length;
                }
                if next <= start {
                    break;
                }
                start = next;
            }
        }
        Some(true)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn sees_changes_and_only_those_that_matter() {
        // the journal is the whole drive's; only these folders count
        let base = dunce::canonicalize(std::env::temp_dir()).unwrap().join(format!("juno-usn-{}", std::process::id()));
        let (root, other) = (base.join("tracked"), base.join("other"));
        for folder in [root.join("sub"), other.clone()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(root.join("sub").join("a.txt"), "one").unwrap();
        let roots = [root.clone()];
        let Some(before) = mark(&roots) else {
            eprintln!("no change journal on this drive: nothing to test");
            return;
        };
        assert!(unchanged_since(&before, &roots, &[]));
        std::fs::write(other.join("b.txt"), "elsewhere").unwrap();
        assert!(unchanged_since(&before, &roots, &[]), "a change somewhere else");
        std::fs::write(root.join("sub").join("a.txt"), "two").unwrap();
        assert!(!unchanged_since(&before, &roots, &[]), "a file changed");
        let mark2 = mark(&roots).unwrap();
        assert!(unchanged_since(&mark2, &roots, &[]));
        std::fs::remove_dir_all(root.join("sub")).unwrap();
        assert!(!unchanged_since(&mark2, &roots, &[]), "a folder was deleted");
        let mark3 = mark(&roots).unwrap();
        std::fs::rename(other.join("b.txt"), root.join("b.txt")).unwrap();
        assert!(!unchanged_since(&mark3, &roots, &[]), "a file was moved in");
        assert!(unchanged_since(&mark3, &roots, &[root.clone()]), "an ignored folder");
        assert!(!unchanged_since("C:\\|1|1", &roots, &[]), "another journal");
        assert!(!unchanged_since("", &roots, &[]));
        let _ = std::fs::remove_dir_all(&base);
    }
}
