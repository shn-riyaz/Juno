//! The alert when Windows blocks the search engine (juno-core::blocked): a Windows notification, once; a small window under
//! the search bar, until it is closed; and a block at the top of Settings → Search for as long as it lasts, with a button
//! to Windows' own Smart App Control page. Juno changes nothing there. When the engine runs again, all of it goes.

use std::path::PathBuf;

use juno_core::blocked::Block;
use serde_json::{json, Value};
use slint::ComponentHandle;

use crate::{settings_ui, Panel, Prefs};

/// VirusTotal's report on the Juno 0.2.2 zip. Its engine folder (llama.cpp b12318) is the one Juno still comes with: with
/// another build of the engine, SAFE and this need a new scan.
const SCAN: &str = "https://www.virustotal.com/gui/file/f1d56c698a4452db44c55d79bee53ba38f842d4ebd32d1cb62d5f7f483a0eb49";
const SAFE: &str = "Is it safe? llama-server.exe comes from llama.cpp, a widely used open-source project. On VirusTotal, 66 virus \
                    scanners found nothing.";
const HELP: &str = "https://shn-riyaz.github.io/Juno/#smart-app-control";

/// What was already said and closed, until the engine runs again.
fn file() -> PathBuf {
    settings_ui::home().join("engine_block.json")
}

fn told(key: &str) -> bool {
    std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()).is_some_and(|v| v[key] == true)
}

fn remember(key: &str) {
    let target = file();
    if let Some(parent) = target.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut state = json!({"notified": told("notified"), "closed": told("closed")});
    state[key] = json!(true);
    let _ = std::fs::write(target, state.to_string());
}

/// Shows that the engine is blocked, or (None) runs again. The notification to give, the first time.
pub fn show(ui: &Panel, block: Option<Block>) -> Option<(String, String)> {
    let prefs = ui.global::<Prefs>();
    let (title, text) = match block {
        Some(Block::SmartAppControl) => (
            "Smart App Control blocked Juno’s search engine",
            "Windows stopped llama-server.exe because it isn’t signed and Windows doesn’t know it. Search by meaning and answers \
             from a model on this PC are off; search by name and text still works.\n\nWindows can’t allow a single app: the \
             engine runs only with Smart App Control off. On an up-to-date Windows 11 you can turn it back on.",
        ),
        Some(Block::Policy) => (
            "Windows blocked Juno’s search engine",
            "A security rule on this PC stopped llama-server.exe. Search by meaning and answers from a model on this PC are off; \
             search by name and text still works. On a work or school PC, ask whoever manages it to allow the file.",
        ),
        None => ("", ""),
    };
    prefs.set_engine_title(title.into());
    prefs.set_engine_text(if text.is_empty() { String::new() } else { format!("{text}\n\n{SAFE}") }.into());
    prefs.set_engine_smart(block == Some(Block::SmartAppControl));
    prefs.set_engine_closed(told("closed"));
    if ui.get_in_settings() {
        settings_ui::fill(ui);
    }
    let Some(block) = block else {
        let _ = std::fs::remove_file(file());
        return None;
    };
    if told("notified") {
        return None;
    }
    remember("notified");
    let title = if block == Block::SmartAppControl { "Smart App Control blocked part of Juno" } else { "Windows blocked part of Juno" };
    Some((title.into(), "Search by meaning is off. Search by name and text still works. Click to see why.".into()))
}

/// Settings → Search, where the alert is explained.
pub fn explain(ui: &Panel) {
    crate::show_settings(ui, true);
    ui.global::<Prefs>().set_page(2);
}

/// The alert's buttons: what follows "engine-" in the action.
pub fn action(ui: &Panel, what: &str) {
    let prefs = ui.global::<Prefs>();
    match what {
        "why" => explain(ui),
        "close" => {
            remember("closed");
            prefs.set_engine_closed(true);
        }
        "windows" => {
            // Windows Security's Smart App Control page (Microsoft's own address for it): the choice is made there
            #[cfg(windows)]
            let _ = std::process::Command::new("explorer.exe").arg("windowsdefender://smartapp/").spawn();
        }
        "help" => {
            let _ = juno_core::opener::open_url(HELP);
        }
        "scan" => {
            let _ = juno_core::opener::open_url(SCAN);
        }
        "retry" => {
            let Some(runtime) = settings_ui::runtime().filter(|_| !prefs.get_engine_busy()) else { return };
            prefs.set_engine_busy(true);
            let weak = ui.as_weak();
            let _ = std::thread::Builder::new().name("engine again".into()).spawn(move || {
                let result = runtime.try_again();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.global::<Prefs>().set_engine_busy(false);
                    match result {
                        Ok(()) => settings_ui::notice(&ui, "The search engine runs: search by meaning is back", false),
                        Err(error) => settings_ui::notice(&ui, &format!("Still not running: {error}"), true),
                    }
                });
            });
        }
        _ => {}
    }
}
