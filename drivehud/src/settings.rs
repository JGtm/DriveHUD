//! A copy of the menu's choices: `settings.txt` in the `drivehud` folder beside `drivehud.dll` (in
//! `%LOCALAPPDATA%\DriveHUD` only where the mods folder takes nothing, as the log).
//!
//! The mod itself keeps them in the game's folder (`mods\evail-speedometer\store.txt`), which every
//! port on the PC shares, through the game's own file calls. Where that folder is write-protected
//! they were gone at the next start, and only the mod's own log said so (issue 15, v2.1.2). Now the
//! newest of the two counts, and DriveHUD.log says which one was read and where they were saved.
//!
//! From larp-more-better v0.9.0 the game runs as the play folder's own `larp.exe`, so its "game's
//! folder" is the play folder. What the versions before it kept beside the game's files is read
//! where there is no copy yet ([`before`]).

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::SystemTime;

/// What the mod calls to get the copy, to keep it, and to say which store it took
/// (`zrox::storage::HostRead`, `HostWrite`, `HostChose`).
pub type Read = unsafe extern "C" fn(*mut u8, usize) -> isize;
pub type Write = unsafe extern "C" fn(*const u8, usize, i32) -> i32;
pub type Chose = extern "C" fn(i32);

const FILE: &str = "settings.txt";

/// Where the file can be, the first choice first.
fn places() -> Vec<PathBuf> {
    [crate::log::own_folder().map(|f| f.join(crate::game::link::MOD_FOLDER)), crate::log::spare_path()].into_iter().flatten().collect()
}

/// The newest file with something in it.
fn newest(places: &[PathBuf]) -> Option<(PathBuf, Vec<u8>)> {
    let mut found: Vec<(SystemTime, PathBuf, Vec<u8>)> = places
        .iter()
        .filter_map(|p| {
            let file = p.join(FILE);
            let bytes = std::fs::read(&file).ok().filter(|b| !b.is_empty())?;
            let at = std::fs::metadata(&file).and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            Some((at, file, bytes))
        })
        .collect();
    // The first choice wins where two are as old.
    found.reverse();
    found.into_iter().max_by_key(|f| f.0).map(|(_, file, bytes)| (file, bytes))
}

/// The mod's own store in the folder of the game's files, for a port that starts the game from a
/// folder of its own: `named` (the launcher's `LARP_GAME_DIR`), else the `larp-game-dir.txt` in `exe_dir`.
fn before(exe_dir: &Path, named: Option<PathBuf>) -> Option<(PathBuf, Vec<u8>)> {
    let game = named.filter(|d| !d.as_os_str().is_empty()).or_else(|| {
        let text = std::fs::read_to_string(exe_dir.join("larp-game-dir.txt")).ok()?;
        Some(PathBuf::from(text.trim())).filter(|d| !d.as_os_str().is_empty())
    })?;
    let file = game.join(r"mods\evail-speedometer\store.txt");
    let bytes = std::fs::read(&file).ok().filter(|b| !b.is_empty())?;
    Some((file, bytes))
}

/// What the mod gets beside its own store: the copy, else what an older version of the port kept.
fn kept() -> Option<(PathBuf, Vec<u8>)> {
    newest(&places()).or_else(|| {
        let exe = std::env::current_exe().ok()?;
        before(exe.parent()?, crate::port::switch_os("GAME_DIR").map(PathBuf::from))
    })
}

/// Whole or not at all: the bytes go to a file beside it, which then takes its place.
fn put(folder: &Path, data: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let (file, new) = (folder.join(FILE), folder.join("settings.new"));
    let written = std::fs::File::create(&new).and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all())).and_then(|()| std::fs::rename(&new, &file));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    Ok(file)
}

/// Writes to the first place that takes it; else what each of them said.
fn keep(places: &[PathBuf], data: &[u8]) -> Result<PathBuf, String> {
    let mut said = Vec::new();
    for p in places {
        match put(p, data) {
            Ok(file) => return Ok(file),
            Err(e) => said.push(format!("{}: {e}", p.display())),
        }
    }
    Err(if said.is_empty() { "no folder for them".into() } else { said.join("; ") })
}

/// The mod asks for the copy, at its start on the game's thread.
///
/// # Safety
/// `buf` must take `len` bytes.
pub unsafe extern "C" fn read(buf: *mut u8, len: usize) -> isize {
    let Some((file, bytes)) = kept() else { return -1 };
    if bytes.len() > len {
        crate::log!("settings: {} is too large ({} bytes), left alone", file.display(), bytes.len());
        return -1;
    }
    // SAFETY: the caller's buffer, `bytes.len()` of its `len` bytes.
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, bytes.len()) };
    bytes.len() as isize
}

/// The mod says which store counts, once at its start (`zrox::storage::FROM_...`).
pub extern "C" fn chose(from: i32) {
    match from {
        0 => crate::log!("settings: none kept yet"),
        1 => crate::log!("settings: read from the game's folder"),
        _ => crate::log!("settings: read from the copy, {}", kept().map(|(f, _)| f.display().to_string()).unwrap_or_default()),
    }
}

/// The mod hands the choices over, a second after a change; `game`: the game's folder took them.
///
/// # Safety
/// `data` must have `len` readable bytes.
pub unsafe extern "C" fn write(data: *const u8, len: usize, game: i32) -> i32 {
    static SAID: AtomicU32 = AtomicU32::new(0);
    // SAFETY: the caller's promise.
    let kept = keep(&places(), unsafe { std::slice::from_raw_parts(data, len) });
    let first = SAID.fetch_add(1, Ordering::Relaxed) < 20;
    if first {
        crate::log!("settings: {}", said(game != 0, &kept));
    }
    i32::from(kept.is_ok())
}

/// What the log says of a save.
fn said(game: bool, kept: &Result<PathBuf, String>) -> String {
    match (game, kept) {
        (true, Ok(file)) => format!("saved in the game's folder, with a copy in {}", file.display()),
        (true, Err(e)) => format!("saved in the game's folder; no copy ({e})"),
        (false, Ok(file)) => format!("the game's folder takes nothing; saved in {}", file.display()),
        (false, Err(e)) => format!("NOT saved: neither the game's folder nor these take them ({e})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("drivehud-settings-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn kept_and_read_again() {
        let d = folder("again");
        let at = [d.join("one"), d.join("two")];
        assert!(newest(&at).is_none(), "nothing at first");
        assert_eq!(keep(&at, b"mph\ttrue\n").unwrap(), at[0].join(FILE), "the first place, made when it is not there");
        assert_eq!(newest(&at).unwrap(), (at[0].join(FILE), b"mph\ttrue\n".to_vec()));
        keep(&at, b"mph\tfalse\n").unwrap();
        assert_eq!(newest(&at).unwrap().1, b"mph\tfalse\n", "written over");
        assert_eq!(std::fs::read_dir(&at[0]).unwrap().count(), 1, "nothing left beside it");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_place_that_takes_nothing() {
        let d = folder("blocked");
        // A file where the folder should be: nothing can be made in it.
        std::fs::write(d.join("one"), b"x").unwrap();
        let at = [d.join("one"), d.join("two")];
        assert_eq!(keep(&at, b"size\t125\n").unwrap(), at[1].join(FILE));
        assert_eq!(newest(&at).unwrap().1, b"size\t125\n");
        let why = keep(&at[..1], b"size\t125\n").unwrap_err();
        assert!(why.contains("one"), "{why}");
        assert!(keep(&[], b"x").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_an_older_larp_kept_beside_the_game_is_found() {
        let d = folder("before");
        let (play, game) = (d.join("play"), d.join("game"));
        let store = game.join(r"mods\evail-speedometer");
        std::fs::create_dir_all(&play).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(store.join("store.txt"), b"style\t2\n").unwrap();
        assert!(before(&play, None).is_none(), "a port that says nothing of the game's folder");
        std::fs::write(play.join("larp-game-dir.txt"), format!("{}\n", game.display())).unwrap();
        assert_eq!(before(&play, None).unwrap().1, b"style\t2\n");
        assert_eq!(before(&play, Some(PathBuf::new())).unwrap().1, b"style\t2\n", "an empty name is none");
        assert!(before(&play, Some(play.clone())).is_none(), "the launcher's word goes first");
        assert_eq!(before(&d, Some(game.clone())).unwrap().0, store.join("store.txt"));
        std::fs::write(store.join("store.txt"), b"").unwrap();
        assert!(before(&play, None).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_newest_counts_and_an_empty_one_does_not() {
        let d = folder("newest");
        let at = [d.join("one"), d.join("two")];
        keep(&at[..1], b"old").unwrap();
        keep(&at[1..], b"new").unwrap();
        let old = SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options().write(true).open(at[0].join(FILE)).unwrap().set_modified(old).unwrap();
        assert_eq!(newest(&at).unwrap().1, b"new");
        std::fs::write(at[1].join(FILE), b"").unwrap();
        assert_eq!(newest(&at).unwrap().1, b"old", "a file cut off to nothing is passed over");
        let _ = std::fs::remove_dir_all(&d);
    }
}
