//! Has the game draw the speedometer beside its minimap (2026-12-30, `crate::map_form`): as shapes in its movie
//! "minimap", which lies under the map and its icons, so that the icons are on top as they are on the map's own
//! frame. The way is asymm's ("DriveHUD, Minimap Edition"); here the calls are made in the game's own job for
//! that movie, where nobody else is at it (`crate::hud` tells why).
//!
//! The movie keeps what is drawn until it is told otherwise.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use zrox::host::Mutex;
use zrox::scaleform::JobMovie;
use zrox::{Game, MovieArg, MovieValue};

use crate::map_form::{self, Draw, Map, Shown};

const NAME: &str = "minimap";
/// Between two drawings, at least; and the same is drawn again after so long, should the movie be another.
const EVERY_MS: u64 = 50;
const ANEW_MS: u64 = 2000;
/// Between two looks for the movie.
const LOOK_MS: u64 = 100;
/// So long the first drawing is waited for; the usual gauge shows until it is there.
const REFUSALS: u32 = 5;

/// How many movies of that name are told apart.
const MOST: usize = 4;
/// Their views in draw order, and the width and height of each one's stage as its job read it (0 not yet).
static VIEWS: [AtomicUsize; MOST] = [const { AtomicUsize::new(0) }; MOST];
static STAGES: [AtomicU64; MOST] = [const { AtomicU64::new(0) }; MOST];
/// The one that is drawn into.
static TARGET: AtomicUsize = AtomicUsize::new(0);

/// What is to be drawn, until the job takes it.
static NEXT: Mutex<Vec<Draw>> = Mutex::new(Vec::new());
/// The number of the newest drawing, and of the last one taken.
static ASKED: AtomicU32 = AtomicU32::new(0);
static TAKEN: AtomicU32 = AtomicU32::new(0);
/// The view of the last one that was drawn whole, how many were refused in a row, and for the log: how many were
/// drawn, with how many calls the last one, and what they took in all and the longest (processor clock, thousands).
static DRAWN: AtomicUsize = AtomicUsize::new(0);
static REFUSED: AtomicU32 = AtomicU32::new(0);
static TIMES: AtomicU32 = AtomicU32::new(0);
static TOOK: AtomicU64 = AtomicU64::new(0);
static LONGEST: AtomicU64 = AtomicU64::new(0);
static CALLS: AtomicU32 = AtomicU32::new(0);

fn stage(w: f32, h: f32) -> u64 {
    u64::from(w.to_bits()) << 32 | u64::from(h.to_bits())
}

fn stage_size(word: u64) -> (f32, f32) {
    (f32::from_bits((word >> 32) as u32), f32::from_bits(word as u32))
}

/// Whether a stage is the whole screen's, and as wide as the shapes are laid out for.
fn is_whole((w, h): (f32, f32)) -> bool {
    h > 100.0 && (w - h * 16.0 / 9.0).abs() <= w / 100.0
}

/// The first of the movies that has the whole screen, once all before it are known.
fn pick(movies: impl Iterator<Item = (usize, u64)>) -> Option<usize> {
    for (view, word) in movies {
        if view == 0 || word == 0 {
            return None;
        }
        if is_whole(stage_size(word)) {
            return Some(view);
        }
    }
    None
}

/// The game has moved the movie in `view` on, on this thread.
pub fn in_job(view: usize) {
    if view == 0 {
        return;
    }
    if let Some(i) = VIEWS.iter().position(|v| v.load(Ordering::Acquire) == view) {
        if STAGES[i].load(Ordering::Acquire) == 0 {
            // SAFETY: the view of the scene this job holds, as `on_movie_job` gives it.
            if let Some(m) = unsafe { JobMovie::of(view) } {
                let number = |v: Option<MovieValue>| match v {
                    Some(MovieValue::Num(n)) => n as f32,
                    Some(MovieValue::Int(n)) => n as f32,
                    Some(MovieValue::UInt(n)) => n as f32,
                    _ => 0.0,
                };
                let (w, h) = (number(m.get(c"root.stage.stageWidth")), number(m.get(c"root.stage.stageHeight")));
                if w > 0.0 && h > 0.0 {
                    STAGES[i].store(stage(w, h), Ordering::Release);
                }
            }
        }
    }
    let asked = ASKED.load(Ordering::Acquire);
    if view != TARGET.load(Ordering::Acquire) || asked == TAKEN.load(Ordering::Acquire) {
        return;
    }
    let draws = {
        let mut next = NEXT.lock();
        TAKEN.store(ASKED.load(Ordering::Acquire), Ordering::Release);
        core::mem::take(&mut *next)
    };
    let tall = VIEWS.iter().zip(&STAGES).find(|(v, _)| v.load(Ordering::Acquire) == view).map_or(0.0, |(_, s)| stage_size(s.load(Ordering::Acquire)).1);
    if draws.is_empty() || tall <= 0.0 {
        return;
    }
    // SAFETY: as above.
    let Some(m) = (unsafe { JobMovie::of(view) }) else { return };
    // SAFETY: reads the processor's clock.
    let begun = unsafe { core::arch::x86_64::_rdtsc() };
    let whole = draws.iter().all(|d| call(&m, d, tall / 1440.0));
    // SAFETY: as above.
    let took = unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(begun);
    if whole {
        TIMES.fetch_add(1, Ordering::Relaxed);
        TOOK.fetch_add(took / 1000, Ordering::Relaxed);
        LONGEST.fetch_max(took / 1000, Ordering::Relaxed);
        CALLS.store(draws.len() as u32, Ordering::Relaxed);
        REFUSED.store(0, Ordering::Relaxed);
        DRAWN.store(view, Ordering::Release);
    } else {
        // No half of it stays.
        call(&m, &Draw::Clear, 1.0);
        REFUSED.fetch_add(1, Ordering::Relaxed);
    }
}

/// One drawing call, for a stage `k` times the size the shapes are laid out in.
fn call(m: &JobMovie, d: &Draw, k: f32) -> bool {
    let n = |v: f32| MovieArg::Num(f64::from(v));
    let at = |v: f32| n(v * k);
    match *d {
        Draw::Clear => m.call(c"root.graphics.clear", &[]),
        Draw::Fill(c, a) => m.call(c"root.graphics.beginFill", &[MovieArg::Num(c.into()), n(a)]),
        Draw::End => m.call(c"root.graphics.endFill", &[]),
        Draw::Pen(w, c, a) => m.call(c"root.graphics.lineStyle", &[at(w), MovieArg::Num(c.into()), n(a)]),
        Draw::NoPen => m.call(c"root.graphics.lineStyle", &[]),
        Draw::Move(x, y) => m.call(c"root.graphics.moveTo", &[at(x), at(y)]),
        Draw::Line(x, y) => m.call(c"root.graphics.lineTo", &[at(x), at(y)]),
        Draw::Bend(a, b, x, y) => m.call(c"root.graphics.curveTo", &[at(a), at(b), at(x), at(y)]),
    }
    .is_some()
}

#[derive(Default)]
pub struct State {
    looked: u64,
    at: u64,
    shown: Option<(Shown, Map, usize)>,
    /// Something of ours is in the movie.
    there: bool,
    told: Option<bool>,
    timed: bool,
}

fn put(draws: Vec<Draw>) {
    *NEXT.lock() = draws;
    ASKED.fetch_add(1, Ordering::AcqRel);
}

fn find(g: &Game<'_>) {
    let mut views = [0; MOST];
    for (to, m) in views.iter_mut().zip(g.game_movies().into_iter().filter(|m| m.name == NAME && m.view != 0)) {
        *to = m.view;
    }
    for (i, &v) in views.iter().enumerate() {
        if VIEWS[i].swap(v, Ordering::AcqRel) != v {
            STAGES[i].store(0, Ordering::Release);
        }
    }
    let target = pick(VIEWS.iter().zip(&STAGES).map(|(v, s)| (v.load(Ordering::Acquire), s.load(Ordering::Acquire))));
    TARGET.store(target.unwrap_or(0), Ordering::Release);
}

/// Shows `wanted` beside the map, or takes away what is there. Whether the game draws it: until it does, and
/// where it will not, the usual gauge shows.
pub fn step(g: &Game<'_>, s: &mut State, wanted: Option<Shown>, right: Option<f32>) -> bool {
    if (wanted.is_none() && !s.there) || !zrox::scaleform::movie_jobs() {
        return false;
    }
    let now = g.now_ms();
    if now.saturating_sub(s.looked) >= LOOK_MS {
        s.looked = now;
        find(g);
    }
    let target = TARGET.load(Ordering::Acquire);
    let Some(shown) = wanted.filter(|_| REFUSED.load(Ordering::Relaxed) < REFUSALS) else {
        s.shown = None;
        if core::mem::take(&mut s.there) {
            put(Vec::from([Draw::Clear]));
        }
        return false;
    };
    let drawn = DRAWN.load(Ordering::Acquire);
    if s.told != Some(drawn != 0) {
        s.told = Some(drawn != 0);
        zrox::log!("minimap gauge: {}", if drawn != 0 { "the game draws it" } else { "waiting for the game's minimap" });
    }
    let times = TIMES.load(Ordering::Relaxed);
    if times >= 200 && !s.timed {
        s.timed = true;
        let (all, longest) = (TOOK.load(Ordering::Relaxed), LONGEST.load(Ordering::Relaxed));
        zrox::log!("minimap gauge: {} calls, {} thousand clocks a drawing, the longest {longest}", CALLS.load(Ordering::Relaxed), all / u64::from(times));
    }
    if target == 0 {
        // The game shows no minimap now: a gauge that was on it goes with it.
        return drawn != 0;
    }
    let next = (shown, Map::ending_at(right), target);
    let (same, since) = (s.shown == Some(next), now.saturating_sub(s.at));
    if s.shown.is_none() || since >= ANEW_MS || !same && since >= EVERY_MS {
        s.at = now;
        s.shown = Some(next);
        s.there = true;
        put(map_form::draw(&next.0, &next.1));
    }
    drawn != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_movie_as_large_as_the_screen() {
        let (small, whole, wide) = (stage(64.0, 64.0), stage(2560.0, 1440.0), stage(3440.0, 1440.0));
        let of = |m: &[(usize, u64)]| pick(m.iter().copied());
        assert_eq!(of(&[(1, small), (2, whole), (3, whole)]), Some(2));
        assert_eq!(of(&[(1, 0), (2, whole)]), None, "the first has not said yet");
        assert_eq!(of(&[(1, small), (0, 0)]), None);
        assert_eq!(of(&[(1, wide), (2, small)]), None, "the shapes are laid out for 16:9");
        assert_eq!(stage_size(whole), (2560.0, 1440.0));
    }
}
