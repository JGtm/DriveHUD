//! The main choices of the menu in the game's own settings too (2026-12-30), for who plays with a controller:
//! Native Settings (rdtg, gitlab.com/rdtg/native-settings) shows a mod's rows there and keeps them in a small file
//! beside itself, `DriveHUD.ini`. What it writes there counts within a second, and what the menu of DriveHUD
//! changes is written back, so the two always say the same. Without Native Settings nothing is done, and no file made.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

const FILE: &str = "DriveHUD.ini";
const EVERY: Duration = Duration::from_millis(400);
/// So long the mod has to take what it is told, before what it has counts again.
const PATIENCE: Duration = Duration::from_secs(5);

/// The mod's `drivehud_choices`; its numbers are as its `choices.rs` says.
static ASK: OnceLock<crate::game::link::Choices> = OnceLock::new();
const READY: u32 = 1 << 31;

/// A row's key, the place of its value in the number, and its values' names.
struct Key {
    name: &'static str,
    shift: u32,
    bits: u32,
    values: &'static [(u32, &'static str)],
    told: &'static str,
}

const ON_OFF: &[(u32, &str)] = &[(0, "0"), (1, "1")];
const KEYS: [Key; 5] = [
    Key {
        name: "gauge",
        shift: 0,
        bits: 0xFF,
        values: &[(0xFF, "off"), (4, "arc"), (5, "arc_revs"), (0, "standard"), (1, "minimal"), (2, "dashboard"), (3, "windshield")],
        told: "off, arc (round the minimap's corner), arc_revs (the same, for the revs), standard, minimal, dashboard, windshield",
    },
    Key {
        name: "position",
        shift: 8,
        bits: 0xFF,
        values: &[(0, "lower_right"), (1, "lower_middle"), (4, "beside_map"), (3, "lower_left"), (2, "right_middle"), (5, "custom")],
        told: "lower_right, lower_middle, beside_map, lower_left, right_middle, custom (DriveHUD's Move row); not for the arc",
    },
    Key { name: "size", shift: 16, bits: 0xFF, values: &[(80, "80"), (100, "100"), (125, "125"), (150, "150")], told: "80, 100, 125, 150 percent; not for the arc" },
    Key { name: "mph", shift: 24, bits: 1, values: ON_OFF, told: "0 km/h, 1 mph" },
    Key { name: "hide_in_first_person", shift: 25, bits: 1, values: ON_OFF, told: "1 hides the speedometer in first person" },
];

/// What the file says, over `now` where it says nothing (or nothing there is).
fn read(text: &str, now: u32) -> u32 {
    let mut word = now;
    for line in text.lines() {
        let Some((name, value)) = line.split_once('=') else { continue };
        let Some(key) = KEYS.iter().find(|k| k.name.eq_ignore_ascii_case(name.trim())) else { continue };
        if let Some(&(v, _)) = key.values.iter().find(|v| v.1.eq_ignore_ascii_case(value.trim())) {
            word = word & !(key.bits << key.shift) | v << key.shift;
        }
    }
    word
}

fn write(word: u32) -> String {
    let mut out = String::from("; Evail's DriveHUD, as the game's settings show it (Native Settings). Counts within a second.\r\n");
    for k in &KEYS {
        if let Some((_, value)) = k.values.iter().find(|v| v.0 == word >> k.shift & k.bits) {
            out.push_str(&format!("; {}\r\n{} = {value}\r\n", k.told, k.name));
        }
    }
    out
}

/// What is to be done now.
#[derive(Debug, PartialEq)]
enum Do {
    Nothing,
    /// The mod is to take this.
    Tell(u32),
    /// The file is to say this.
    Write(u32),
}

/// Which of the two has changed since they last said the same.
#[derive(Default)]
struct Both {
    agreed: Option<u32>,
    /// The mod was told, and has not taken it yet.
    told: Option<Instant>,
}

impl Both {
    fn step(&mut self, file: Option<u32>, has: u32, now: Instant) -> Do {
        if self.told.is_some_and(|t| has != self.agreed.unwrap_or(has) && now.duration_since(t) < PATIENCE) && file == self.agreed {
            return Do::Nothing;
        }
        match file {
            Some(file) if self.agreed != Some(file) && file != has => {
                (self.agreed, self.told) = (Some(file), Some(now));
                Do::Tell(file)
            }
            Some(file) if file == has => {
                (self.agreed, self.told) = (Some(has), None);
                Do::Nothing
            }
            _ => {
                (self.agreed, self.told) = (Some(has), None);
                Do::Write(has)
            }
        }
    }
}

#[derive(Default)]
struct State {
    looked: Option<Instant>,
    file: Option<PathBuf>,
    /// When the file was last changed, and what it said then.
    seen: Option<(SystemTime, String)>,
    both: Both,
    failed: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

pub fn start(ask: crate::game::link::Choices) {
    let _ = ASK.set(ask);
}

/// From DriveHUD's own thread, as often as it likes.
pub fn tick(now: Instant) {
    let Some(ask) = ASK.get() else { return };
    let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
    let s = state.get_or_insert_default();
    if s.looked.is_some_and(|t| now.duration_since(t) < EVERY) {
        return;
    }
    s.looked = Some(now);
    let has = ask(0);
    if has & READY == 0 {
        return;
    }
    if s.file.is_none() {
        let Some(folder) = folder_of_native_settings() else { return };
        crate::log!("settings: also in the game's own (Native Settings), through {}", folder.join(FILE).display());
        s.file = Some(folder.join(FILE));
    }
    let Some(file) = s.file.clone() else { return };
    let says = look(&file, &mut s.seen).map(|text| read(text, has));
    match s.both.step(says, has, now) {
        Do::Nothing => {}
        Do::Tell(word) => _ = ask(word),
        Do::Write(word) => match std::fs::write(&file, write(word)) {
            Ok(()) => s.failed = false,
            Err(e) if !std::mem::replace(&mut s.failed, true) => crate::log!("settings: {} can't be written ({e})", file.display()),
            Err(_) => {}
        },
    }
}

/// The file's text, read again only where it has changed.
fn look<'a>(file: &Path, seen: &'a mut Option<(SystemTime, String)>) -> Option<&'a str> {
    let Ok(at) = std::fs::metadata(file).and_then(|m| m.modified()) else {
        *seen = None;
        return None;
    };
    if seen.as_ref().is_none_or(|s| s.0 != at) {
        // Being written just now: the next look has it.
        if let Ok(text) = std::fs::read_to_string(file) {
            *seen = Some((at, text));
        }
    }
    seen.as_ref().map(|s| s.1.as_str())
}

/// Where Native Settings is, once it is loaded: its own files are beside it.
fn folder_of_native_settings() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};
    let name: Vec<u16> = "NativeSettings.asi\0".encode_utf16().collect();
    let mut path = vec![0u16; 1024];
    // SAFETY: a terminated name; room for the path and its length.
    let n = unsafe {
        let module = GetModuleHandleW(name.as_ptr());
        if module.is_null() { 0 } else { GetModuleFileNameW(module, path.as_mut_ptr(), path.len() as u32) }
    } as usize;
    (n > 0 && n < path.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&path[..n]))).and_then(|p| Some(p.parent()?.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARC: u32 = READY | 4 | 100 << 16 | 1 << 25;
    const MINIMAL: u32 = READY | 1 | 100 << 16 | 1 << 25;

    #[test]
    fn the_file_there_and_back() {
        for word in [ARC, ARC + 1, MINIMAL, READY | 0xFF | 5 << 8 | 150 << 16 | 1 << 24] {
            assert_eq!(read(&write(word), READY), word, "{}", write(word));
        }
        // As Native Settings writes: a line of its own, the others left as they are.
        assert_eq!(read("GAUGE=arc\nposition = nowhere\nother=1\n; mph = 1\n", MINIMAL), ARC);
        assert_eq!(read("", ARC), ARC);
    }

    #[test]
    fn whichever_changed_last_counts() {
        let t = Instant::now();
        let mut b = Both::default();
        assert_eq!(b.step(None, MINIMAL, t), Do::Write(MINIMAL), "no file yet");
        assert_eq!(b.step(Some(MINIMAL), MINIMAL, t), Do::Nothing);
        assert_eq!(b.step(Some(ARC), MINIMAL, t), Do::Tell(ARC), "changed in the game's settings");
        assert_eq!(b.step(Some(ARC), MINIMAL, t), Do::Nothing, "not taken yet");
        assert_eq!(b.step(Some(ARC), ARC, t), Do::Nothing);
        assert_eq!(b.step(Some(ARC), MINIMAL, t), Do::Write(MINIMAL), "changed in DriveHUD's menu");
        assert_eq!(b.step(Some(MINIMAL), MINIMAL, t), Do::Nothing);
        // The mod does not have it (a place of one's own, with none put): the file says what is.
        assert_eq!(b.step(Some(ARC), MINIMAL, t), Do::Tell(ARC));
        assert_eq!(b.step(Some(ARC), MINIMAL, t + PATIENCE), Do::Write(MINIMAL));
        // At the start the file counts: it may have been changed since.
        assert_eq!(Both::default().step(Some(ARC), MINIMAL, t), Do::Tell(ARC));
        assert_eq!(Both::default().step(Some(ARC), ARC, t), Do::Nothing);
    }

    #[test]
    fn a_changed_file_is_read_again() {
        let file = std::env::temp_dir().join(format!("drivehud-native-{}.ini", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let mut seen = None;
        assert_eq!(look(&file, &mut seen), None);
        std::fs::write(&file, "mph = 0").unwrap();
        assert_eq!(look(&file, &mut seen), Some("mph = 0"));
        std::fs::write(&file, "mph = 1").unwrap();
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(SystemTime::now() + Duration::from_secs(2)).unwrap();
        assert_eq!(look(&file, &mut seen), Some("mph = 1"));
        std::fs::remove_file(&file).unwrap();
        assert_eq!(look(&file, &mut seen), None);
    }
}
