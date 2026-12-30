//! Asking the game's HUD what it shows where (2026-12-29, issue 22).
//!
//! `map` and `corner` find out by ActionScript's `hitTestPoint` on the "hud" movies. Up to v2.2.2 they
//! called it where the mod works, in the game's pad-input job. The game moves its movies on in jobs of
//! their own, side by side with that one, and a question that came while a movie was being rebuilt went
//! through things that were gone already: the game crashed, after minutes.
//!
//! So the question is put here, and answered by the game's job for that very movie, right after it has
//! moved the movie on: nobody else is at the movie then. The answer is there a picture or two later.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use zrox::host::Mutex;
use zrox::scaleform::JobMovie;
use zrox::{Game, MovieArg, MovieValue};

/// So long a movie's answer is waited for (one that is not shown gives none).
const WAIT_MS: u64 = 400;

/// A question to every one of the HUD's movies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    /// Where the minimap ends on a line (`crate::map`), and where it did before.
    MapEdge { y: f32, known: Option<f32> },
    /// The upper edge of what stands in the corner (`crate::corner`), if it is known already.
    CornerTop { known: Option<f32> },
}

/// One movie's answer: the place, in parts as the question has it, and how wide its stage is for its height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Found {
    pub at: f32,
    pub wide: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Is {
    Open,
    /// The movie's job is at it.
    Taken,
    Done(Option<Found>),
}

/// The question now, and how far each movie is with it, in draw order.
#[derive(Debug)]
struct Board {
    number: u32,
    ask: Ask,
    since: u64,
    movies: Vec<(usize, Is)>,
}

impl Board {
    const fn new() -> Self {
        Self { number: 0, ask: Ask::CornerTop { known: None }, since: 0, movies: Vec::new() }
    }

    /// Puts a question in place of the one there is. `None` with nobody to ask.
    fn put(&mut self, ask: Ask, views: impl Iterator<Item = usize>, now: u64) -> Option<u32> {
        self.number = self.number.wrapping_add(1);
        (self.ask, self.since) = (ask, now);
        self.movies.clear();
        self.movies.extend(views.filter(|v| *v != 0).map(|v| (v, Is::Open)));
        (!self.movies.is_empty()).then_some(self.number)
    }

    fn open(&self) -> u32 {
        self.movies.iter().filter(|(_, is)| *is == Is::Open).count() as u32
    }

    /// The question for the movie in `view`, once.
    fn take(&mut self, view: usize) -> Option<(u32, Ask)> {
        let (_, is) = self.movies.iter_mut().find(|(v, is)| *v == view && *is == Is::Open)?;
        *is = Is::Taken;
        Some((self.number, self.ask))
    }

    /// Its answer, unless another question has come meanwhile.
    fn answer(&mut self, number: u32, view: usize, found: Option<Found>) {
        if number == self.number {
            if let Some((_, is)) = self.movies.iter_mut().find(|(v, is)| *v == view && *is == Is::Taken) {
                *is = Is::Done(found);
            }
        }
    }

    /// What the movies said, once all have or none more will.
    fn read(&mut self, number: u32, now: u64) -> Option<Vec<Found>> {
        if number != self.number {
            return Some(Vec::new());
        }
        if now.saturating_sub(self.since) < WAIT_MS && self.movies.iter().any(|(_, is)| !matches!(is, Is::Done(_))) {
            return None;
        }
        let said = self.movies.drain(..).filter_map(|(_, is)| if let Is::Done(f) = is { f } else { None }).collect();
        Some(said)
    }
}

static BOARD: Mutex<Board> = Mutex::new(Board::new());
/// How many movies have not taken the question up: the jobs look at this alone while there is none.
static OPEN: AtomicU32 = AtomicU32::new(0);

/// Has the game's jobs for its movies answer.
pub fn start() {
    zrox::scaleform::on_movie_job(in_job);
}

/// Asks the HUD's movies on screen now; [`answers`] has what they say. `None`: nobody can be asked.
pub fn ask(g: &Game<'_>, ask: Ask) -> Option<u32> {
    if !zrox::scaleform::movie_jobs() {
        return None;
    }
    let movies = g.game_movies();
    let mut board = BOARD.lock();
    let number = board.put(ask, movies.iter().filter(|m| m.name == "hud").map(|m| m.view), g.now_ms());
    OPEN.store(board.open(), Ordering::Release);
    number
}

/// The answers of those that have one, in draw order; `None` as long as some are waited for.
pub fn answers(g: &Game<'_>, number: u32) -> Option<Vec<Found>> {
    let mut board = BOARD.lock();
    let said = board.read(number, g.now_ms());
    OPEN.store(board.open(), Ordering::Release);
    said
}

/// The game has moved the movie in `view` on, on this thread.
fn in_job(view: usize) {
    crate::map_movie::in_job(view);
    if OPEN.load(Ordering::Acquire) == 0 {
        return;
    }
    let taken = {
        let mut board = BOARD.lock();
        let taken = board.take(view);
        OPEN.store(board.open(), Ordering::Release);
        taken
    };
    let Some((number, ask)) = taken else { return };
    // SAFETY: the view of the scene this job holds, as `on_movie_job` gives it.
    let found = unsafe { JobMovie::of(view) }.and_then(|m| look(&m, ask));
    BOARD.lock().answer(number, view, found);
}

fn number(v: Option<MovieValue>) -> f32 {
    match v {
        Some(MovieValue::Num(n)) => n as f32,
        Some(MovieValue::Int(n)) => n as f32,
        Some(MovieValue::UInt(n)) => n as f32,
        _ => 0.0,
    }
}

fn look(m: &JobMovie, ask: Ask) -> Option<Found> {
    let [w, h] = [c"root.stage.stageWidth", c"root.stage.stageHeight"].map(|p| number(m.get(p)));
    if !(w > 0.0 && h > 0.0) {
        return None;
    }
    let hit = |x: f32, y: f32| {
        let at = [MovieArg::Num(x.into()), MovieArg::Num(y.into()), MovieArg::Bool(true)];
        matches!(m.call(c"root.hitTestPoint", &at), Some(MovieValue::Bool(true)))
    };
    let at = match ask {
        Ask::MapEdge { y, known } => crate::map::edge(&mut |x| hit(x * h, y * h), known),
        Ask::CornerTop { known } => crate::corner::top(&mut |x, y| hit(x * w, y * h), known),
    };
    at.map(|at| Found { at, wide: w / h })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASK: Ask = Ask::MapEdge { y: 0.95, known: None };
    const FOUND: Option<Found> = Some(Found { at: 0.31, wide: 1.78 });

    #[test]
    fn each_movie_answers_once_and_in_draw_order() {
        let mut b = Board::new();
        let n = b.put(ASK, [10, 0, 20, 30].into_iter(), 1000).expect("asked");
        assert_eq!(b.open(), 3, "one without a view is not asked");
        assert_eq!(b.take(99), None, "another movie of the game's");
        assert_eq!(b.take(30), Some((n, ASK)));
        assert_eq!(b.take(30), None, "its next picture");
        assert_eq!((b.take(10), b.open()), (Some((n, ASK)), 1));
        b.answer(n, 30, Some(Found { at: 0.4, wide: 1.0 }));
        b.answer(n, 10, FOUND);
        assert_eq!(b.read(n, 1050), None, "one is waited for");
        assert!(b.take(20).is_some());
        assert_eq!(b.read(n, 1050), None, "it is at it");
        b.answer(n, 20, None);
        assert_eq!(b.read(n, 1050), Some(alloc::vec![FOUND.unwrap(), Found { at: 0.4, wide: 1.0 }]));
        assert_eq!(b.open(), 0);
    }

    #[test]
    fn one_that_is_not_moved_on_is_not_waited_for_long() {
        let mut b = Board::new();
        let n = b.put(ASK, [10, 20].into_iter(), 1000).unwrap();
        b.take(10);
        b.answer(n, 10, FOUND);
        assert_eq!(b.read(n, 1000 + WAIT_MS - 1), None);
        assert_eq!(b.read(n, 1000 + WAIT_MS).map(|f| f.len()), Some(1));
        assert_eq!(b.take(20), None, "too late");
        assert_eq!(b.put(ASK, core::iter::empty(), 2000), None, "no HUD on screen");
    }

    #[test]
    fn an_answer_to_an_older_question_is_nobodys() {
        let mut b = Board::new();
        let old = b.put(ASK, [10].into_iter(), 1000).unwrap();
        b.take(10);
        let new = b.put(Ask::CornerTop { known: Some(0.8) }, [10].into_iter(), 1500).unwrap();
        b.answer(old, 10, FOUND);
        assert_eq!(b.read(new, 1510), None);
        assert_eq!(b.read(old, 1510), Some(Vec::new()), "whoever asked it asks again");
        assert_eq!(b.take(10), Some((new, Ask::CornerTop { known: Some(0.8) })));
        // The same view again, while the older answer is still to come.
        b.answer(old, 10, FOUND);
        assert_eq!(b.read(new, 1520), None);
        b.answer(new, 10, None);
        assert_eq!(b.read(new, 1520), Some(Vec::new()));
    }
}
