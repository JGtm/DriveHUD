//! Where the port draws the game's minimap when it moves it itself. larp-more-better's HUD Placement and HUD
//! Scale (its F10 menu, Overlay) draw the minimap at the screen's edge and in another size on a screen that is
//! wider than 16:9. The game is not told, so it goes on saying where the minimap was: the player's choice is
//! read from the port's own settings, which F10 writes at once.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// How the port draws the minimap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moved {
    /// At the screen's left edge, not where the 16:9 middle of the screen begins.
    pub edge: bool,
    /// Its size, 1 as the game has it.
    pub scale: f32,
}

impl Moved {
    pub const NOT: Moved = Moved { edge: false, scale: 1.0 };

    /// In one word: the size in thousandths, and the edge.
    pub fn word(self) -> u32 {
        (self.scale * 1000.0).round() as u32 | u32::from(self.edge) << 16
    }

    pub fn of(word: u32) -> Moved {
        match word & 0xFFFF {
            0 => Moved::NOT,
            n => Moved { edge: word >> 16 & 1 != 0, scale: n as f32 / 1000.0 },
        }
    }
}

/// What the settings' text says, `other` for a line it lacks (the switch the port has for it).
fn read(text: &str, other: impl Fn(&str) -> Option<String>) -> Moved {
    let find = |key: &str| {
        let line = text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim().eq_ignore_ascii_case(key));
        line.map(|(_, v)| v.split(['#', ';']).next().unwrap_or("").trim().trim_matches(['"', '\'']).trim().to_owned())
    };
    let get = |key: &str, var: &str| find(key).or_else(|| other(var)).filter(|v| !v.is_empty());
    let edge = get("hud_placement", "LARP_HUD_PLACEMENT").is_some_and(|v| v.eq_ignore_ascii_case("screen edges") || v == "1");
    let scale = get("hud_scale", "LARP_HUD_SCALE").and_then(|v| match v.strip_suffix('%') {
        Some(n) => n.trim().parse::<f32>().ok().map(|n| n / 100.0),
        None => v.parse().ok(),
    });
    Moved { edge, scale: scale.filter(|s| (0.5..=1.5).contains(s)).unwrap_or(1.0) }
}

/// The port's settings: the `lmb.toml` it was started with, else `settings.ini` in the title's folder. `None`:
/// not larp.
fn file() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if !exe.file_stem().is_some_and(|n| n.eq_ignore_ascii_case("larp")) {
        return None;
    }
    crate::bindings::larp_config().or_else(|| {
        let own = std::env::var_os("LARP_DATA_DIR").filter(|v| !v.is_empty()).map(PathBuf::from);
        let data = own.or_else(|| std::env::var_os("LOCALAPPDATA").map(|l| Path::new(&l).join("larp")))?;
        Some(data.join("7952987A").join("settings.ini"))
    })
}

/// How the port draws the minimap now: the file is looked at twice a second, and read when it changed.
pub fn now() -> Moved {
    static KEPT: Mutex<Option<(Instant, Option<SystemTime>, Moved)>> = Mutex::new(None);
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, _, m)) = *kept
        && at.elapsed() < Duration::from_millis(500)
    {
        return m;
    }
    let var = |name: &str| std::env::var(name).ok();
    // With this switch the port changes the game's own HUD instead, and the game's answers are right.
    let path = file().filter(|_| !var("LARP_EXPERIMENTAL_VIRTUAL_HUD").is_some_and(|v| v.trim() == "1"));
    let changed = path.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
    if let Some((at, was, m)) = kept.as_mut()
        && *was == changed
    {
        *at = Instant::now();
        return *m;
    }
    let m = match &path {
        // While the port writes it, it can't be read: as it was, and once more in a moment.
        Some(p) => match std::fs::read_to_string(p) {
            Ok(text) => read(&text, var),
            Err(_) if changed.is_some() => return kept.map_or(Moved::NOT, |(_, _, m)| m),
            Err(_) => read("", var),
        },
        None => Moved::NOT,
    };
    if kept.map_or(Moved::NOT, |(_, _, m)| m) != m {
        let place = if m.edge { "at the screen's edge" } else { "in its place" };
        crate::log!("screen: the port's settings put the minimap {place}, at {:.0} % of its size", m.scale * 100.0);
    }
    *kept = Some((Instant::now(), changed, m));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ports_settings_say_where_the_minimap_is() {
        let none = |_: &str| None;
        let toml = "[display]\nresolution = \"3440x1440\"\n[graphics.game]\nhud_placement = \"screen edges\"\nhud_scale = \"75%\" # small\n";
        assert_eq!(read(toml, none), Moved { edge: true, scale: 0.75 });
        assert_eq!(read("[game]\r\nhud_placement = centered\r\nhud_scale = 125%\r\n", none), Moved { edge: false, scale: 1.25 });
        assert_eq!(read("", none), Moved::NOT);
        assert_eq!(read("hud_scale = \"900%\"\nhud_placement = \"\"\n", none), Moved::NOT);
        // Its switches count where the file says nothing.
        let switches = |name: &str| Some(if name == "LARP_HUD_SCALE" { "50%" } else { "Screen Edges" }.to_owned());
        assert_eq!(read("", switches), Moved { edge: true, scale: 0.5 });
        assert_eq!(read(toml, switches), Moved { edge: true, scale: 0.75 });
    }

    #[test]
    fn it_goes_in_one_word_and_out_again() {
        for m in [Moved::NOT, Moved { edge: true, scale: 1.5 }, Moved { edge: false, scale: 0.75 }] {
            assert_eq!(Moved::of(m.word()), m);
        }
        assert_eq!(Moved::of(0), Moved::NOT);
    }
}
