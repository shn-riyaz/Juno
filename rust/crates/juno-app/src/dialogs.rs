//! Windows' own folder chooser (IFileOpenDialog with FOS_PICKFOLDERS).
//! It runs on a thread of its own with no modal owner (avoiding cross-thread AttachThreadInput deadlocks);
//! a re-entrancy guard prevents double-clicking from leaking `pinned = true`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use slint::ComponentHandle;

use crate::Panel;

static PICKING: AtomicBool = AtomicBool::new(false);

/// Asks for a folder; ``done`` runs on the UI thread with the folder chosen (not when the chooser is cancelled).
pub fn pick_folder(ui: &Panel, title: &str, done: impl FnOnce(&Panel, PathBuf) + Send + 'static) {
    if PICKING.swap(true, Ordering::SeqCst) {
        return;
    }
    let was_pinned = ui.get_pinned();
    ui.set_pinned(true);
    let (weak, title) = (ui.as_weak(), title.to_string());
    let spawned = std::thread::Builder::new().name("folder chooser".into()).spawn(move || {
        let chosen = choose(&title);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            PICKING.store(false, Ordering::SeqCst);
            ui.set_pinned(was_pinned);
            crate::show_panel(&ui);
            if let Some(folder) = chosen {
                done(&ui, folder);
            }
        });
    });
    if spawned.is_err() {
        PICKING.store(false, Ordering::SeqCst);
        ui.set_pinned(was_pinned);
    }
}

#[cfg(windows)]
fn choose(title: &str) -> Option<PathBuf> {
    use windows::core::HSTRING;
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
    use windows::Win32::UI::Shell::{FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH};
    unsafe {
        let initialized = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let result = (|| -> windows::core::Result<PathBuf> {
            let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            dialog.SetOptions(dialog.GetOptions()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            dialog.SetTitle(&HSTRING::from(title))?;
            dialog.Show(None)?;
            let item = dialog.GetResult()?;
            let name = item.GetDisplayName(SIGDN_FILESYSPATH)?;
            let path = name.to_string().map_err(|_| windows::core::Error::empty())?;
            CoTaskMemFree(Some(name.0 as *const _));
            Ok(PathBuf::from(path))
        })();
        if initialized {
            CoUninitialize();
        }
        result.ok()
    }
}

#[cfg(not(windows))]
fn choose(_title: &str) -> Option<PathBuf> {
    None
}
