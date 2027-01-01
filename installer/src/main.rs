//! The slide-to-install window: copies Juno.app (next to "Install Juno.app" on the disk image) into /Applications.
slint::include_modules!();

use std::path::PathBuf;
use std::process::Command;

fn source_app() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("JUNO_APP_SRC") {
        return Some(PathBuf::from(path));
    }
    // <volume>/Install Juno.app/Contents/MacOS/installer → <volume>/.payload/Juno.app
    let exe = std::env::current_exe().ok()?;
    Some(exe.ancestors().nth(4)?.join(".payload").join("Juno.app"))
}

fn destination() -> PathBuf {
    std::env::var("JUNO_APP_DEST").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("/Applications/Juno.app"))
}

fn install() -> Result<(), String> {
    let source = source_app().filter(|path| path.exists()).ok_or("Juno.app was not found on the disk image")?;
    let dest = destination();
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|e| format!("Could not replace the old Juno: {e}"))?;
    }
    let copied = Command::new("/usr/bin/ditto").arg(&source).arg(&dest).status().map_err(|e| e.to_string())?;
    if !copied.success() {
        return Err("Copying into Applications failed".into());
    }
    // a copy from a downloaded disk image carries the quarantine flag, which would ask again on first launch
    let _ = Command::new("/usr/bin/xattr").args(["-dr", "com.apple.quarantine"]).arg(&dest).status();
    Ok(())
}

/// A trackpad tap: a light tick while sliding, a thud as the icon lands, a flourish as the papers pop.
#[cfg(target_os = "macos")]
fn haptic(kind: i32) {
    use objc2_app_kit::{NSHapticFeedbackManager, NSHapticFeedbackPattern, NSHapticFeedbackPerformanceTime, NSHapticFeedbackPerformer};
    let pattern = match kind {
        0 => NSHapticFeedbackPattern::Alignment,
        1 => NSHapticFeedbackPattern::LevelChange,
        _ => NSHapticFeedbackPattern::Generic,
    };
    NSHapticFeedbackManager::defaultPerformer().performFeedbackPattern_performanceTime(pattern, NSHapticFeedbackPerformanceTime::Now);
}

#[cfg(not(target_os = "macos"))]
fn haptic(_kind: i32) {}

fn main() -> Result<(), slint::PlatformError> {
    let ui = Installer::new()?;
    if let Some(demo) = std::env::var("INSTALLER_DEMO").ok().and_then(|v| v.parse::<f32>().ok()) {
        ui.set_demo(demo);
    }
    let weak = ui.as_weak();
    ui.on_install(move || {
        let weak = weak.clone();
        std::thread::spawn(move || {
            let result = install();
            let _ = weak.upgrade_in_event_loop(move |ui| match result {
                Ok(()) => ui.set_phase(2),
                Err(message) => {
                    ui.set_message(message.into());
                    ui.set_phase(3);
                }
            });
        });
    });
    ui.on_open_app(|| {
        let _ = Command::new("/usr/bin/open").arg(destination()).status();
        let _ = slint::quit_event_loop();
    });
    ui.on_haptic(haptic);
    ui.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
    // a finished slide, for screenshots and checks
    if std::env::var("INSTALLER_DEMO").ok().and_then(|v| v.parse::<f32>().ok()).is_some_and(|v| v >= 1.0) {
        ui.set_phase(1);
        ui.invoke_install();
    }
    ui.run()
}
