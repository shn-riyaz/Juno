#[cfg(windows)]
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::Command;

fn main() {
    slint_build::compile("ui/panel.slint").expect("ui/panel.slint");
    println!("cargo:rerun-if-changed=ui");
    #[cfg(windows)]
    embed_windows_resources();
}

#[cfg(windows)]
fn embed_windows_resources() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let ico = manifest_dir.join("../../../juno/assets/juno.ico");
    println!("cargo:rerun-if-changed={}", ico.display());

    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".into());
    let mut parts = version
        .split(['.', '-', '+'])
        .filter_map(|p| p.parse::<u16>().ok())
        .collect::<Vec<_>>();
    while parts.len() < 4 {
        parts.push(0);
    }
    let (v0, v1, v2, v3) = (parts[0], parts[1], parts[2], parts[3]);
    let icon_line = if ico.is_file() {
        let escaped = ico.to_string_lossy().replace('\\', "/");
        format!("IDI_ICON1 ICON \"{escaped}\"\n")
    } else {
        println!("cargo:warning=juno.ico not found at {}; skipping embedded app icon", ico.display());
        String::new()
    };

    let rc = format!(
        "{icon_line}
1 VERSIONINFO
FILEVERSION {v0},{v1},{v2},{v3}
PRODUCTVERSION {v0},{v1},{v2},{v3}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK \"StringFileInfo\"
    BEGIN
        BLOCK \"040904B0\"
        BEGIN
            VALUE \"CompanyName\", \"Juno\"
            VALUE \"FileDescription\", \"Juno \\227 Local Semantic File Search\"
            VALUE \"FileVersion\", \"{version}\"
            VALUE \"InternalName\", \"juno.exe\"
            VALUE \"OriginalFilename\", \"juno.exe\"
            VALUE \"ProductName\", \"Juno\"
            VALUE \"ProductVersion\", \"{version}\"
        END
    END
    BLOCK \"VarFileInfo\"
    BEGIN
        VALUE \"Translation\", 0x0409, 1200
    END
END
"
    );

    let rc_path = out_dir.join("juno.rc");
    let res_path = out_dir.join("juno.res");
    if let Err(err) = std::fs::write(&rc_path, rc) {
        println!("cargo:warning=Could not write {}: {err}", rc_path.display());
        return;
    }

    let Some(rc_exe) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found on PATH; skipping Windows icon and version resource");
        return;
    };

    let status = Command::new(&rc_exe)
        .args(["/nologo", "/fo"])
        .arg(&res_path)
        .arg(&rc_path)
        .status();
    match status {
        Ok(s) if s.success() && res_path.is_file() => {
            println!("cargo:rustc-link-arg-bins={}", res_path.display());
        }
        Ok(s) => {
            println!("cargo:warning={} exited with {s}; skipping Windows resource", rc_exe.display());
        }
        Err(err) => {
            println!("cargo:warning=Failed to invoke {}: {err}; skipping Windows resource", rc_exe.display());
        }
    }
}

#[cfg(windows)]
fn find_rc_exe() -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        let Some(base) = std::env::var_os(env_key) else { continue };
        let kits_bin = Path::new(&base).join("Windows Kits").join("10").join("bin");
        let Ok(entries) = std::fs::read_dir(&kits_bin) else { continue };
        let mut versions: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        for dir in versions.into_iter().rev() {
            let candidate = dir.join("x64").join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}
