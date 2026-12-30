//! How far right the game's minimap reaches, asked of the game (2026-12-28, issue 22).
//!
//! The game has two sizes of it (Settings, UI, Minimap Size), and the ports lay the HUD out in their own
//! ways on wide screens, so the place beside it is measured: ActionScript's `hitTestPoint` tells whether a
//! point is on something (as in `corner`; `hud` asks it where that is safe). The "minimap" movies answer no everywhere; one of the "hud" ones has
//! the minimap's field, exactly as wide as it is in both sizes, and just as wide while the minimap is turned off
//! (seen 2026-12-28). The edge is looked for by halves, one line at a time, only while the speedometer stands
//! there. Of three lines the shortest counts, should something stick out over it.

extern crate alloc;

use core::sync::atomic::{AtomicU32, Ordering};

use zrox::Game;

use crate::hud::{self, Ask};

/// Between two readings, and until the edge is known.
const EVERY_MS: u64 = 250;
const FIRST_MS: u64 = 60;
/// The lines asked about, in parts of the height: all of them cross the smallest minimap.
const LINES: [f32; 3] = [0.95, 0.93, 0.91];
/// Two places from the left, in parts of the height: always on the minimap, and always right of it.
const ON: f32 = 0.10;
const OFF: f32 = 0.75;
/// How exactly the edge is found, and how far a mark sticks out over it.
const FINE: f32 = 0.001;
const MARK: f32 = 0.02;

/// Where the edge is on one line.
pub fn edge(hit: &mut impl FnMut(f32) -> bool, known: Option<f32>) -> Option<f32> {
    if let Some(k) = known.filter(|k| *k - MARK > ON && *k + MARK < OFF) {
        if hit(k - 2.0 * FINE) && !hit(k + 2.0 * FINE) {
            return Some(k);
        }
    }
    // Not shown now, or something as wide as the screen is hit.
    if !hit(ON) || hit(OFF) {
        return None;
    }
    let (mut on, mut off) = (ON, OFF);
    while off - on > FINE {
        let x = (on + off) / 2.0;
        if hit(x) {
            on = x;
        } else {
            off = x;
        }
    }
    Some((on + off) / 2.0)
}

#[derive(Default)]
struct Lines {
    line: usize,
    round: [Option<f32>; LINES.len()],
    /// What the round before said.
    before: Option<f32>,
    told: Option<f32>,
}

impl Lines {
    /// Takes one line's edge; the minimap's when that is another than before (in two rounds alike, so not while
    /// it slides in or grows).
    fn take(&mut self, found: Option<f32>) -> Option<f32> {
        self.round[self.line] = found;
        self.line = (self.line + 1) % LINES.len();
        if self.line != 0 {
            return None;
        }
        let shortest = self.round.iter().copied().flatten().reduce(f32::min)?;
        let same = self.before.replace(shortest).is_some_and(|b| (b - shortest).abs() <= 2.0 * FINE);
        // Marks on all three lines make it a little longer only.
        let news = self.told.is_none_or(|t| shortest < t - 2.0 * FINE || shortest > t + MARK);
        (same && news).then(|| *self.told.insert(shortest))
    }
}

/// Where the minimap ends in parts of the height, as last told ([`right`]); 0 not known.
static RIGHT: AtomicU32 = AtomicU32::new(0);

/// The minimap's right edge in parts of the HUD's height, once it was measured.
pub fn right() -> Option<f32> {
    Some(f32::from_bits(RIGHT.load(Ordering::Relaxed))).filter(|r| *r > 0.0)
}

#[derive(Default)]
pub struct State {
    next: u64,
    lines: Lines,
    /// How wide the HUD that was measured is, in parts of its height.
    wide: f32,
    /// The question the HUD has not answered yet.
    asked: Option<u32>,
}

/// One reading, when it is time for one and the speedometer stands beside the minimap: the HUD is asked, and
/// its answer read at one of the next calls.
pub fn step(g: &Game<'_>, s: &mut State, beside: bool) {
    let now = g.now_ms();
    if !beside {
        return;
    }
    if let Some(number) = s.asked {
        let Some(said) = hud::answers(g, number) else { return };
        s.asked = None;
        let found = said.first();
        if let Some(f) = found.filter(|f| (s.wide - f.wide).abs() > FINE) {
            // Another screen, or the HUD laid out anew.
            (s.wide, s.lines) = (f.wide, Lines::default());
        } else if let Some(right) = s.lines.take(found.map(|f| f.at)) {
            zrox::log!("speedometer: the minimap ends at {:.4} of the HUD's height, the HUD {:.4} wide", right, s.wide);
            RIGHT.store(right.to_bits(), Ordering::Relaxed);
            zrox::speedo::minimap(right, s.wide);
        }
    }
    if now < s.next {
        return;
    }
    s.next = now + if s.lines.told.is_some() { EVERY_MS } else { FIRST_MS };
    if !g.pause_menu_shown() {
        s.asked = hud::ask(g, Ask::MapEdge { y: LINES[s.lines.line], known: s.lines.told });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The edges of the two sizes, measured on pictures 1440 lines tall.
    const LARGE: f32 = 598.0 / 1440.0;
    const NORMAL: f32 = 446.0 / 1440.0;

    /// Nine readings of a minimap that ends at `right`, with `marks` sticking out on so many of the lines.
    fn read(l: &mut Lines, right: Option<f32>, marks: usize) -> (Option<f32>, usize) {
        let (mut told, mut asked) = (None, 0);
        for _ in 0..9 {
            let out = if l.line < marks { 19.0 / 1440.0 } else { 0.0 };
            let known = l.told;
            let found = edge(&mut |x| { asked += 1; right.is_some_and(|r| x >= 0.03 && x < r + out) }, known);
            told = l.take(found).or(told);
        }
        (told, asked)
    }

    fn near(a: Option<f32>, b: f32) -> bool {
        a.is_some_and(|a| (a - b).abs() <= 2.0 * FINE)
    }

    #[test]
    fn both_sizes_are_found_and_a_change_is_seen() {
        let mut l = Lines::default();
        assert!(near(read(&mut l, Some(LARGE), 0).0, LARGE));
        let (told, asked) = read(&mut l, Some(LARGE), 0);
        assert_eq!(told, None, "nothing new");
        assert_eq!(asked, 18, "two questions a reading while it stays");
        assert!(near(read(&mut l, Some(NORMAL), 0).0, NORMAL));
        assert!(near(read(&mut l, Some(LARGE), 0).0, LARGE));
        // Not so many questions that the game would notice.
        assert!(read(&mut Lines::default(), Some(NORMAL), 0).1 <= 9 * 13);
    }

    #[test]
    fn marks_on_the_edge_do_not_move_it() {
        for marks in 1..=2 {
            let mut l = Lines::default();
            assert!(near(read(&mut l, Some(NORMAL), marks).0, NORMAL), "{marks}");
        }
        let mut l = Lines::default();
        read(&mut l, Some(LARGE), 0);
        assert_eq!(read(&mut l, Some(LARGE), 3).0, None, "marks on every line");
        assert!(near(l.told, LARGE));
        // They were there from the start: right as soon as one line is free.
        let mut l = Lines::default();
        read(&mut l, Some(LARGE), 3);
        assert!(near(read(&mut l, Some(LARGE), 2).0, LARGE));
    }

    #[test]
    fn a_minimap_that_is_not_there_or_moves_tells_nothing() {
        let mut l = Lines::default();
        read(&mut l, Some(NORMAL), 0);
        assert_eq!(read(&mut l, None, 0).0, None, "turned off: it stays where it was");
        assert!(near(l.told, NORMAL));
        assert_eq!(edge(&mut |_| true, None), None, "the whole screen is hit");
        // It grows, a little each reading.
        let mut l = Lines::default();
        for i in 0..12 {
            let r = 0.2 + 0.015 * i as f32;
            let found = edge(&mut |x| x < r, l.told);
            assert_eq!(l.take(found), None);
        }
    }
}
