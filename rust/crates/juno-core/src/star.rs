//! When to ask, gently, for a star on GitHub: only someone who found Juno useful, and only a few times ever.
//!
//! Juno counts the files opened from it (a number and the days, never which files) in JUNO_HOME\star.json. After
//! USES of them on DAYS different days the panel may show one line under itself, at most TIMES times, GAP apart.
//! A click on it, the star or the ×, ends it for good. Nothing is sent anywhere: the star opens the GitHub page.

use std::fs::{File, OpenOptions};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const REPO: &str = "shn-riyaz/Juno";
pub const PAGE: &str = "https://github.com/shn-riyaz/Juno";
static STATE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
const USES: u32 = 10;
const DAYS: u32 = 3;
const TIMES: u32 = 3;
const DAY: u64 = 24 * 3600;
const GAP: u64 = 14 * DAY;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct State {
    /// Files opened from Juno, until USES.
    uses: u32,
    /// Different days it was used on, until DAYS, and the last of them (days since 1970).
    days: u32,
    last_day: u64,
    /// Times the line was shown, and when last.
    shown: u32,
    last_shown: u64,
    /// The star or the × was clicked.
    done: bool,
}

impl State {
    fn used(&mut self, now: u64) -> bool {
        let before = self.clone();
        if self.done {
            return false;
        }
        self.uses = (self.uses + 1).min(USES);
        if now / DAY != self.last_day && self.days < DAYS {
            self.days += 1;
            self.last_day = now / DAY;
        }
        *self != before
    }

    fn due(&self, now: u64) -> bool {
        !self.done
            && self.uses >= USES
            && self.days >= DAYS
            && self.shown < TIMES
            && (self.shown == 0 || now.saturating_sub(self.last_shown) >= GAP)
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn lock_state(home: &Path) -> Option<File> {
    let _ = std::fs::create_dir_all(home);
    let file = OpenOptions::new().create(true).append(true).read(true).open(home.join("star.lock")).ok()?;
    file.lock().ok()?;
    Some(file)
}

fn load(home: &Path) -> State {
    std::fs::read_to_string(home.join("star.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

fn save(home: &Path, state: &State) -> bool {
    let tid = format!("{:?}", std::thread::current().id()).replace(['(', ')'], "");
    let temp = home.join(format!("star.{}.{tid}.tmp", std::process::id()));
    let ok = std::fs::create_dir_all(home).is_ok()
        && std::fs::write(&temp, serde_json::to_string_pretty(state).unwrap_or_default()).is_ok()
        && std::fs::rename(&temp, home.join("star.json")).is_ok();
    if !ok {
        let _ = std::fs::remove_file(&temp);
    }
    ok
}

/// A file was opened from Juno.
pub fn used(home: &Path) {
    let _held = STATE_LOCK.lock().unwrap();
    let _lock = lock_state(home);
    let mut state = load(home);
    if state.used(now()) {
        save(home, &state);
    }
}

pub fn due(home: &Path) -> bool {
    load(home).due(now())
}

/// Remembers that the line is being shown; false when that cannot be saved (then it must not show, or it would
/// come back every time).
pub fn shown(home: &Path) -> bool {
    let _held = STATE_LOCK.lock().unwrap();
    let _lock = lock_state(home);
    let mut state = load(home);
    state.shown += 1;
    state.last_shown = now();
    save(home, &state)
}

/// The star or the × was clicked: never again.
pub fn done(home: &Path) {
    let _held = STATE_LOCK.lock().unwrap();
    let _lock = lock_state(home);
    let mut state = load(home);
    state.done = true;
    save(home, &state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_only_after_real_use_and_seldom() {
        let start = 20_000 * DAY;
        let mut state = State::default();
        for _ in 0..50 {
            state.used(start);
        }
        assert!(!state.due(start), "one busy day is not enough");
        state.used(start + DAY);
        assert!(!state.due(start + DAY));
        state.used(start + 5 * DAY);
        let mut at = start + 5 * DAY;
        assert!(state.due(at));
        assert!(!state.used(at), "nothing more to count or write");
        for _ in 0..TIMES {
            assert!(state.due(at));
            state.shown += 1;
            state.last_shown = at;
            assert!(!state.due(at + GAP - 1));
            at += GAP;
        }
        assert!(!state.due(at + 1000 * DAY), "ignored three times: no more");

        let few = State { uses: USES - 1, days: DAYS, ..State::default() };
        assert!(!few.due(start));
        let clicked = State { uses: USES, days: DAYS, done: true, ..State::default() };
        assert!(!clicked.due(start));
    }

    #[test]
    fn remembers_in_its_file() {
        let home = std::env::temp_dir().join(format!("juno-star-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert!(!due(&home));
        used(&home);
        assert_eq!((load(&home).uses, load(&home).days), (1, 1));
        save(&home, &State { uses: USES, days: DAYS, ..State::default() });
        assert!(due(&home));
        assert!(shown(&home));
        assert!(!due(&home));
        save(&home, &State { uses: USES, days: DAYS, ..State::default() });
        done(&home);
        assert!(!due(&home));
        let _ = std::fs::remove_dir_all(&home);
    }
}
