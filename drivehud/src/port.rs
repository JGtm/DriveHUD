//! Which port this is, and what it can do.
//!
//! There are more than a dozen ports of the game, most of them made from one another, and new ones come. What
//! DriveHUD has to know of one it reads off the port itself, not off a list of names: the ports carry the names
//! of their switches in their program (`LARP_HUD_PLACEMENT`, `SUSPECT_HUD_PLACEMENT`, `VCRR_HUD_PLACEMENT`: read
//! in the source of eleven ports, 2026-12-29), and a switch begins with a name the port goes by.
//!
//! Where the exe is the game itself, a library of the port reads the keys, the mouse and the pads, and
//! draws. Vodka Continued's native renderer calls its exe `larp.exe` too, and has it in a folder that is
//! made anew at each preparation (read in its source, 2026-12-28).

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use windows_sys::Win32::System::LibraryLoader::{GetModuleFileNameW, GetModuleHandleW};

use crate::game::find;

/// larp-more-better's, from v0.9.0 on.
const LARP: &str = "larp_runtime.dll";
/// The native renderers': Vodka Continued and LarpSandwich, Tequila, Mandy, Polka, Victory Bogdy. One that is not
/// here is told by its having loaded DriveHUD ([`other`]).
const NATIVE: [&str; 5] = ["hustler_game.dll", "tequila_native.dll", "leonida_native.dll", "darner_native.dll", "bogdy_native.dll"];

fn loaded(name: &str) -> Option<usize> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    // SAFETY: a plain query. The port loads its library before the mods and never lets it go.
    let module = unsafe { GetModuleHandleW(wide.as_ptr()) } as usize;
    (module != 0).then_some(module)
}

fn exe_module() -> usize {
    // SAFETY: a plain query.
    unsafe { GetModuleHandleW(std::ptr::null()) as usize }
}

fn file_of(module: usize) -> PathBuf {
    let mut name = [0u16; 1024];
    // SAFETY: a module handle and our buffer.
    let len = unsafe { GetModuleFileNameW(module as _, name.as_mut_ptr(), name.len() as u32) } as usize;
    PathBuf::from(String::from_utf16_lossy(&name[..len.min(name.len())]))
}

/// The modules DriveHUD's loading was asked from, the nearest first.
static ASKED: [AtomicUsize; 8] = [const { AtomicUsize::new(0) }; 8];

/// Keeps who is loading DriveHUD. From `DllMain`: only looks at the stack, everything else comes later.
pub fn note_who_loads() {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    use windows_sys::Win32::System::LibraryLoader::{GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleHandleExW};
    let mut frames = [std::ptr::null_mut::<core::ffi::c_void>(); 48];
    // SAFETY: our own buffer.
    let n = unsafe { RtlCaptureStackBackTrace(0, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    let (mut last, mut kept) = (0, 0);
    for &frame in &frames[..n] {
        let mut m = std::ptr::null_mut();
        // SAFETY: an address looked up, the module's count left as it is.
        let found = unsafe { GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, frame.cast(), &mut m) } != 0;
        if found && m as usize != last && kept < ASKED.len() {
            last = m as usize;
            ASKED[kept].store(last, Ordering::Release);
            kept += 1;
        }
    }
}

/// Of the modules that asked, the port's own library: not Windows', not DriveHUD, not another mod.
fn asker(asked: impl IntoIterator<Item = (usize, PathBuf)>, windows: &Path, own: usize) -> Option<(usize, String)> {
    let windows = windows.to_string_lossy().to_ascii_lowercase();
    let of_a_mod = |file: &Path| {
        let folder = file.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().to_ascii_lowercase());
        folder.is_some_and(|f| ["mods", "plugins", "scripts"].contains(&f.as_str()))
    };
    asked
        .into_iter()
        .find(|(m, file)| *m != own && !file.to_string_lossy().to_ascii_lowercase().starts_with(&windows) && !of_a_mod(file))
        .and_then(|(m, file)| Some((m, file.file_name()?.to_string_lossy().to_ascii_lowercase())))
}

/// The library of a port that is none of those named above, where the exe is the game itself: the one that
/// loaded DriveHUD.
fn other() -> Option<&'static (usize, String)> {
    static OTHER: OnceLock<Option<(usize, String)>> = OnceLock::new();
    OTHER
        .get_or_init(|| {
            let exe = exe_module();
            if !find::is_the_game(exe) {
                return None;
            }
            let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()));
            let asked = ASKED.iter().map(|a| a.load(Ordering::Acquire)).filter(|m| *m != 0).map(|m| (m, file_of(m)));
            asker(asked, &windows, crate::log::own_module()).filter(|(m, _)| *m != exe)
        })
        .as_ref()
}

/// The port's library and its name, where the exe is the game itself.
pub fn library() -> Option<(usize, &'static str)> {
    let named = [LARP].into_iter().chain(NATIVE).find_map(|name| Some((loaded(name)?, name)));
    named.or_else(|| other().map(|(m, name)| (*m, name.as_str())))
}

/// Whether `file` (in small letters) is such a library.
pub fn is_library(file: &str) -> bool {
    file == LARP || NATIVE.contains(&file) || other().is_some_and(|(_, name)| name == file)
}

/// Whether this is one of the native renderers.
pub fn native() -> bool {
    NATIVE.iter().any(|name| loaded(name).is_some()) || (loaded(LARP).is_none() && other().is_some())
}

/// The names in a file's name: the whole of it, and its words (`leonida_native.dll`: leonida_native, leonida,
/// native).
fn words(stem: &str) -> Vec<String> {
    let whole: String = stem.to_ascii_uppercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let parts: Vec<String> = whole.split('_').filter(|w| w.len() > 1).map(str::to_owned).collect();
    if parts.len() > 1 { std::iter::once(whole).chain(parts).collect() } else { parts }
}

/// The names the port goes by, in capitals as its switches have them, the surest first: its library's, its
/// program's, and the one it gives the game's image (`suspect-image-<hash>.dll`).
fn names() -> Vec<String> {
    let stem = |f: &Path| f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut all = Vec::new();
    if let Some((_, file)) = library() {
        all.extend(words(&stem(Path::new(file))));
    }
    if let Ok(exe) = std::env::current_exe() {
        all.extend(words(&stem(&exe)));
    }
    if let Some(image) = find::image_name() {
        all.extend(words(&image));
    }
    let mut once = Vec::new();
    for name in all {
        if !once.contains(&name) {
            once.push(name);
        }
    }
    once
}

/// larp's name, which many ports kept for their switches: tried after their own.
const FIRST_NAME: &str = "LARP";

/// What the port was started with for its switch `name`: `SUSPECT_<name>` with a name of its own, or `LARP_<name>`.
pub fn switch_os(name: &str) -> Option<std::ffi::OsString> {
    let of = |port: &str| std::env::var_os(format!("{port}_{name}")).filter(|v| !v.is_empty());
    own().names.iter().find_map(|port| of(port.as_str())).or_else(|| of(FIRST_NAME))
}

/// [`switch_os`] as text.
pub fn switch(name: &str) -> Option<String> {
    switch_os(name).map(|v| v.to_string_lossy().trim().to_owned())
}

/// What the port can do, by the switches it has.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Own {
    pub names: Vec<String>,
    /// It can draw the game's minimap elsewhere and in another size (HUD Placement, HUD Scale).
    pub moves_map: bool,
    /// It keeps the picture's shape in a window of another one, with black beside it (`_STRETCH` turns that off).
    pub keeps_shape: bool,
    /// It keeps its keys as larp does, not as vodka (`controls.ini`, `headlights = H`).
    pub larp_keys: bool,
}

/// Of `switches` (without the port's name), which of them stand in `text` behind one of `names`.
fn stand_in(text: &[u8], names: &[String], switches: [&str; 3]) -> [bool; 3] {
    let mut found = [false; 3];
    for (at, _) in text.iter().enumerate().filter(|(_, b)| **b == b'_') {
        let (before, after) = (&text[..at], &text[at + 1..]);
        for (i, switch) in switches.iter().enumerate() {
            if !found[i] && after.starts_with(switch.as_bytes()) && names.iter().any(|n| before.ends_with(n.as_bytes())) {
                found[i] = true;
            }
        }
        if found == [true; 3] {
            break;
        }
    }
    found
}

/// What the port can do, read off it once. First asked for when the game is found, so its image has its name.
pub fn own() -> &'static Own {
    static OWN: OnceLock<Own> = OnceLock::new();
    OWN.get_or_init(|| {
        let names = names();
        let module = library().map_or_else(exe_module, |(m, _)| m);
        let mut found = [false; 3];
        let asked: Vec<String> = names.iter().cloned().chain([FIRST_NAME.to_owned()]).collect();
        for part in find::constants(module) {
            let here = stand_in(part, &asked, ["HUD_PLACEMENT", "STRETCH", "CONTROLS_INI"]);
            found.iter_mut().zip(here).for_each(|(f, h)| *f |= h);
        }
        let [moves_map, stretch, controls] = found;
        // The native renderers have some of these switches from the port they were made from, but show the picture
        // over the whole window, and keep the keys as vodka does.
        let classic = !native();
        Own { names, moves_map, keeps_shape: classic && stretch, larp_keys: classic && controls }
    })
}

/// In one line, for the log.
pub fn describe() -> String {
    let own = own();
    let mut line = own.names.first().cloned().unwrap_or_else(|| "?".into()).to_ascii_lowercase();
    if let Some((_, file)) = library() {
        line += &format!(", in {file}");
    }
    for (is, what) in [(native(), "a native renderer"), (own.moves_map, "can move the minimap"), (own.keeps_shape, "keeps the picture's shape"), (own.larp_keys, "larp's keys")] {
        if is {
            line = line + "; " + what;
        }
    }
    line
}

/// The folders the port may keep its settings in, the likeliest first.
pub fn data_folders() -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = switch_os("DATA_DIR").map(PathBuf::from).into_iter().collect();
    let exe = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    all.extend([exe, play_folder()].into_iter().flatten().map(|d| d.join("data")));
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).map(PathBuf::from) {
        for name in &own().names {
            let of_it = local.join(name.to_ascii_lowercase());
            all.extend([of_it.join("data"), of_it]);
        }
    }
    all
}

/// The play folder: where bindings.ini and evail-keys.ini are, one up from the program when it sits in a `bin`
/// folder, else beside it. A native renderer's program may lie in a folder that does not last: there it is the
/// one that the mods folder is in.
pub fn play_folder() -> Option<PathBuf> {
    folder_of(&std::env::current_exe().ok()?, crate::log::own_folder().filter(|_| native()).as_deref())
}

fn folder_of(exe: &Path, mods: Option<&Path>) -> Option<PathBuf> {
    let named = |dir: &Path, name: &str| dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case(name));
    let beside = exe.parent()?;
    let from = mods.filter(|m| named(m, "mods")).and_then(Path::parent).unwrap_or(beside);
    Some(from.parent().filter(|_| named(from, "bin")).unwrap_or(from).to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_play_folder() {
        let at = |exe: &str, mods: Option<&str>| folder_of(Path::new(exe), mods.map(Path::new)).unwrap().display().to_string();
        assert_eq!(at(r"C:\vodka\vodka.exe", None), r"C:\vodka");
        assert_eq!(at(r"C:\lmb\bin\larp.exe", None), r"C:\lmb");
        assert_eq!(at(r"C:\cache\native\00ff\larp.exe", Some(r"C:\Vodka Continued\mods")), r"C:\Vodka Continued");
        assert_eq!(at(r"C:\polka\bin\darner.exe", Some(r"C:\polka\bin\mods")), r"C:\polka");
        assert_eq!(at(r"C:\x\larp.exe", Some(r"D:\somewhere else")), r"C:\x");
    }

    #[test]
    fn the_libraries() {
        assert!(is_library("larp_runtime.dll") && is_library("hustler_game.dll") && is_library("bogdy_native.dll") && !is_library("drivehud.dll"));
        assert!(library().is_none() && !native(), "none in this test");
    }

    #[test]
    fn the_library_of_a_port_nobody_named() {
        let at = |list: &[(usize, &str)]| asker(list.iter().map(|(m, f)| (*m, PathBuf::from(f))), Path::new(r"C:\Windows"), 9);
        let windows = (1, r"C:\WINDOWS\SYSTEM32\ntdll.dll");
        let own = (9, r"D:\new port\mods\drivehud.dll");
        assert_eq!(at(&[own, windows, (5, r"D:\new port\New_Native.dll"), (6, r"D:\new port\game.exe")]), Some((5, "new_native.dll".to_owned())));
        // Loaded by another mod's loader, itself a mod of the port.
        assert_eq!(at(&[windows, (3, r"D:\new port\plugins\loader.asi"), windows, (5, r"D:\new port\new.dll")]), Some((5, "new.dll".to_owned())));
        assert_eq!(at(&[own, windows]), None);
    }

    #[test]
    fn the_names_a_port_goes_by() {
        assert_eq!(words("leonida_native"), ["LEONIDA_NATIVE", "LEONIDA", "NATIVE"]);
        assert_eq!(words("vodka-continued"), ["VODKA_CONTINUED", "VODKA", "CONTINUED"]);
        assert_eq!(words("vcrr"), ["VCRR"]);
        assert!(words("").is_empty());
    }

    #[test]
    fn what_a_port_can_do_stands_in_it() {
        let names = ["SUSPECT".to_owned(), "LARP".to_owned()];
        let of = |text: &str| stand_in(text.as_bytes(), &names, ["HUD_PLACEMENT", "STRETCH", "CONTROLS_INI"]);
        assert_eq!(of("onSUSPECT_HUD_PLACEMENTSUSPECT_STRETCHcontrols.iniSUSPECT_CONTROLS_INI"), [true; 3]);
        // Vodka Continued has none; words of others are not the port's.
        assert_eq!(of("LARP_HDR_PAPER_WHITE DXGI_SCALING_STRETCH OTHER_HUD_PLACEMENT _STRETCH LARP_"), [false; 3]);
        assert_eq!(of("LARP_STRETCH"), [false, true, false]);
        assert_eq!(of(""), [false; 3]);
    }
}
