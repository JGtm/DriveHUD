//! Where the port draws the game's minimap when it moves it itself. larp-more-better's HUD Placement and HUD
//! Scale (its F10 menu, Overlay) draw the minimap at the screen's edge and in another size on a screen that is
//! wider than 16:9. The game is not told, so it goes on saying where the minimap was: the player's choice is
//! read from the port's own settings, which F10 writes at once. So is how bright its interface is in HDR.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// How the port draws the minimap.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moved {
    /// At the screen's left edge, not where the 16:9 middle of the screen begins.
    pub edge: bool,
    /// Its size, 1 as the game has it.
    pub scale: f32,
    /// On a screen of any shape: the native renderers do so on a 16:9 one too.
    pub always: bool,
}

impl Moved {
    pub const NOT: Moved = Moved { edge: false, scale: 1.0, always: false };

    /// In one word: the size in thousandths, the edge, and any shape.
    pub fn word(self) -> u32 {
        (self.scale * 1000.0).round() as u32 | u32::from(self.edge) << 16 | u32::from(self.always) << 17
    }

    pub fn of(word: u32) -> Moved {
        match word & 0xFFFF {
            0 => Moved::NOT,
            n => Moved { edge: word >> 16 & 1 != 0, scale: n as f32 / 1000.0, always: word >> 17 & 1 != 0 },
        }
    }
}

/// What the settings' text has for `key`.
fn find(text: &str, key: &str) -> Option<String> {
    let line = text.lines().filter_map(|l| l.split_once('=')).find(|(k, _)| k.trim().eq_ignore_ascii_case(key));
    line.map(|(_, v)| v.split(['#', ';']).next().unwrap_or("").trim().trim_matches(['"', '\'']).trim().to_owned())
}

/// The paper white of the port's interface in nits. larp's F10 writes it as `hdr_game_nits`, larp-more-better in
/// its `lmb.toml` as `hdr_paper_white`; the switch `LARP_HDR_PAPER_WHITE` is what they started with. Of vodka's
/// `hdr_paper_white` in `settings.ini` the switch wins.
fn white(text: &str, toml: bool, switch: Option<String>) -> f32 {
    let (vodkas, larps) = (find(text, "hdr_paper_white"), find(text, "hdr_game_nits"));
    let order = if toml { [vodkas, larps, switch] } else { [larps, switch, vodkas] };
    let nits = order.into_iter().flatten().find_map(|v| v.trim().parse::<f32>().ok().filter(|n| n.is_finite() && *n > 0.0));
    nits.map_or(DEFAULT_WHITE, |n| n.clamp(40.0, 1000.0))
}

const DEFAULT_WHITE: f32 = 150.0;
/// As last read (its bits; 0 not yet).
static WHITE: AtomicU32 = AtomicU32::new(0);

/// The HDR paper white of the port's interface, in nits.
pub fn paper_white() -> f32 {
    match WHITE.load(Ordering::Relaxed) {
        0 => DEFAULT_WHITE,
        bits => f32::from_bits(bits),
    }
}

/// What the settings' text says, `other` for a line it lacks (the switch the port has for it).
fn read(text: &str, other: impl Fn(&str) -> Option<String>) -> Moved {
    let get = |key: &str, var: &str| find(text, key).or_else(|| other(var)).filter(|v| !v.is_empty());
    let edge = get("hud_placement", "HUD_PLACEMENT").is_some_and(|v| v.eq_ignore_ascii_case("screen edges") || v == "1");
    let scale = get("hud_scale", "HUD_SCALE").and_then(|v| match v.strip_suffix('%') {
        Some(n) => n.trim().parse::<f32>().ok().map(|n| n / 100.0),
        None => v.parse().ok(),
    });
    Moved { edge, scale: scale.filter(|s| (0.5..=1.5).contains(s)).unwrap_or(1.0), always: false }
}

/// The port's settings: the `lmb.toml` it was started with, else `settings.ini` in the title's folder.
fn file() -> Option<PathBuf> {
    static FOLDERS: OnceLock<Vec<PathBuf>> = OnceLock::new();
    crate::bindings::larp_config().or_else(|| {
        let folders = FOLDERS.get_or_init(crate::port::data_folders);
        folders.iter().map(|d| d.join("7952987A").join("settings.ini")).find(|f| f.is_file())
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
    let var = crate::port::switch;
    // With this switch the port changes the game's own HUD instead, and the game's answers are right.
    let moves = crate::port::own().moves_map && var("EXPERIMENTAL_VIRTUAL_HUD").is_none_or(|v| v != "1");
    let path = file();
    let changed = path.as_ref().and_then(|p| std::fs::metadata(p).ok()?.modified().ok());
    if let Some((at, was, m)) = kept.as_mut()
        && *was == changed
    {
        *at = Instant::now();
        return *m;
    }
    let text = match path.as_ref().map(text_of) {
        Some(Ok(text)) => text,
        // While the port writes it, it can't be read: as it was, and once more in a moment.
        Some(Err(_)) if changed.is_some() => return kept.map_or(Moved::NOT, |(_, _, m)| m),
        _ => String::new(),
    };
    let m = if moves { Moved { always: crate::port::native(), ..read(&text, var) } } else { Moved::NOT };
    let toml = path.as_ref().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("toml")));
    let nits = white(&text, toml, var("HDR_PAPER_WHITE"));
    if WHITE.swap(nits.to_bits(), Ordering::Relaxed) != nits.to_bits() && nits != DEFAULT_WHITE {
        crate::log!("screen: the port's interface has a paper white of {nits:.0} nits in HDR");
    }
    if kept.map_or(Moved::NOT, |(_, _, m)| m) != m {
        let place = if m.edge { "at the screen's edge" } else { "in its place" };
        crate::log!("screen: the port's settings put the minimap {place}, at {:.0} % of its size", m.scale * 100.0);
    }
    *kept = Some((Instant::now(), changed, m));
    m
}

/// What a settings file says; what is not UTF-8 in it (a comment saved by an old editor) does not matter here.
fn text_of(path: &std::path::PathBuf) -> std::io::Result<String> {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_saved_in_an_old_way_is_read_too() {
        let f = std::env::temp_dir().join(format!("drivehud-port-map-{}.ini", std::process::id()));
        std::fs::write(&f, b"; caf\xe9\r\nhud_scale = 75%\r\n").unwrap();
        let text = text_of(&f);
        std::fs::remove_file(&f).unwrap();
        assert_eq!(read(&text.unwrap(), |_| None).scale, 0.75);
    }

    #[test]
    fn the_ports_settings_say_where_the_minimap_is() {
        let none = |_: &str| None;
        let toml = "[display]\nresolution = \"3440x1440\"\n[graphics.game]\nhud_placement = \"screen edges\"\nhud_scale = \"75%\" # small\n";
        assert_eq!(read(toml, none), Moved { edge: true, scale: 0.75, always: false });
        assert_eq!(read("[game]\r\nhud_placement = centered\r\nhud_scale = 125%\r\n", none), Moved { edge: false, scale: 1.25, always: false });
        assert_eq!(read("", none), Moved::NOT);
        assert_eq!(read("hud_scale = \"900%\"\nhud_placement = \"\"\n", none), Moved::NOT);
        // Its switches count where the file says nothing.
        let switches = |name: &str| Some(if name == "HUD_SCALE" { "50%" } else { "Screen Edges" }.to_owned());
        assert_eq!(read("", switches), Moved { edge: true, scale: 0.5, always: false });
        assert_eq!(read(toml, switches), Moved { edge: true, scale: 0.75, always: false });
    }

    #[test]
    fn the_paper_white_is_the_ports() {
        let switch = |n: &str| Some(n.to_owned());
        assert_eq!(white("", true, None), 150.0);
        assert_eq!(white("[display]\nhdr_paper_white = 300\n", true, switch("200")), 300.0, "changed in F10 since the start");
        assert_eq!(white("[display]\nhdr_peak_nits = 800\n", true, switch("200")), 200.0);
        assert_eq!(white("[game]\r\nhdr_game_nits = 250\r\n", false, switch("200")), 250.0);
        assert_eq!(white("hdr_paper_white = 180\n", false, None), 180.0, "vodka");
        assert_eq!(white("hdr_paper_white = 180\n", false, switch("203 ")), 203.0);
        assert_eq!(white("hdr_paper_white = lots\n", true, None), 150.0);
        assert_eq!(white("hdr_paper_white = 9000\n", true, None), 1000.0);
    }

    #[test]
    fn it_goes_in_one_word_and_out_again() {
        for m in [Moved::NOT, Moved { edge: true, scale: 1.5, always: true }, Moved { edge: false, scale: 0.75, always: false }] {
            assert_eq!(Moved::of(m.word()), m);
        }
        assert_eq!(Moved::of(0), Moved::NOT);
    }
}
