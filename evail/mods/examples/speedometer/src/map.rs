//! How far right the game's minimap reaches, asked of the game (2026-12-28, issue 22).
//!
//! The game has two sizes of it (Settings, UI, Minimap Size), and the ports lay the HUD out in their own
//! ways on wide screens, so the place beside it is measured: ActionScript's `hitTestPoint` tells whether a
//! point is on something (as in `corner`). The "minimap" movies answer no everywhere; one of the "hud" ones has
//! the minimap's field, exactly as wide as it is in both sizes, and just as wide while the minimap is turned off
//! (seen 2026-12-28). The edge is looked for by halves, one line at a time, only while the speedometer stands
//! there. Of three lines the shortest counts, should something stick out over it.

extern crate alloc;

use zrox::{Game, GameMovie, MovieArg, MovieValue};

/// Between two readings, and until the edge is known.
const EVERY_MS: u64 = 250;
const FIRST_MS: u64 = 60;
/// How long a stage's size is taken for granted.
const STAGES_MS: u64 = 3000;
/// The lines asked about, in parts of the height: all of them cross the smallest minimap.
const LINES: [f32; 3] = [0.95, 0.93, 0.91];
/// Two places from the left, in parts of the height: always on the minimap, and always right of it.
const ON: f32 = 0.10;
const OFF: f32 = 0.75;
/// How exactly the edge is found, and how far a mark sticks out over it.
const FINE: f32 = 0.001;
const MARK: f32 = 0.02;

/// Where the edge is on one line.
fn edge(hit: &mut impl FnMut(f32) -> bool, known: Option<f32>) -> Option<f32> {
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

#[derive(Default)]
pub struct State {
    next: u64,
    lines: Lines,
    /// How wide the HUD that was measured is, in parts of its height.
    wide: f32,
    /// The HUD's movies met and the size of their stage, until when.
    stages: alloc::vec::Vec<(usize, [f32; 2])>,
    until: u64,
}

fn number(v: zrox::Result<MovieValue>) -> f32 {
    match v {
        Ok(MovieValue::Num(n)) => n as f32,
        Ok(MovieValue::Int(n)) => n as f32,
        Ok(MovieValue::UInt(n)) => n as f32,
        _ => 0.0,
    }
}

fn stage(g: &Game<'_>, s: &mut State, m: &GameMovie) -> Option<[f32; 2]> {
    if let Some((_, size)) = s.stages.iter().find(|(c, _)| *c == m.component) {
        return Some(*size);
    }
    let size = ["root.stage.stageWidth", "root.stage.stageHeight"].map(|p| number(g.game_movie_get(m, p)));
    if !size.iter().all(|n| *n > 0.0) {
        return None;
    }
    s.stages.push((m.component, size));
    Some(size)
}

/// One reading, when it is time for one and the speedometer stands beside the minimap.
pub fn step(g: &Game<'_>, s: &mut State, beside: bool) {
    let now = g.now_ms();
    if !beside || now < s.next {
        return;
    }
    s.next = now + if s.lines.told.is_some() { EVERY_MS } else { FIRST_MS };
    if g.pause_menu_shown() {
        return;
    }
    if now >= s.until {
        s.until = now + STAGES_MS;
        s.stages.clear();
    }
    let (y, known) = (LINES[s.lines.line], s.lines.told);
    let mut found = None;
    for m in g.game_movies().iter().filter(|m| m.name == "hud") {
        let Some([w, h]) = stage(g, s, m) else { continue };
        let mut hit = |x: f32| {
            let at = [MovieArg::Num((x * h).into()), MovieArg::Num((y * h).into()), MovieArg::Bool(true)];
            matches!(g.game_movie_call(m, "root.hitTestPoint", &at, None), Ok(MovieValue::Bool(true)))
        };
        if let Some(right) = edge(&mut hit, known) {
            found = Some(right);
            if (s.wide - w / h).abs() > FINE {
                // Another screen, or the HUD laid out anew.
                (s.wide, s.lines) = (w / h, Lines::default());
                return;
            }
            break;
        }
    }
    if let Some(right) = s.lines.take(found) {
        zrox::log!("speedometer: the minimap ends at {:.4} of the HUD's height, the HUD {:.4} wide", right, s.wide);
        zrox::speedo::minimap(right, s.wide);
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
