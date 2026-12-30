//! The speedometer joined to the minimap (2026-12-30): the arc of DriveHUD's own dial, bent round the map's lower
//! right corner, for the game itself to draw (`crate::map_movie`). The place and the plate's outline are after
//! "DriveHUD, Minimap Edition" by asymm (GPL-3.0-or-later, git.gtahub.st/pengvin-community), drawn anew.
//!
//! Everything is laid out on a picture 1440 lines tall, y down, from the edges of the map's frame. Each call to
//! the game costs time, so there are few of them.

use alloc::vec::Vec;

use zrox::speedo::{self, Kind};

use crate::glyphs::{self, Font};

/// What it shows, rounded to what can be seen of it, so that equal ones need no new drawing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shown {
    pub kind: Kind,
    /// The arc is in slanted pieces and shows the revs, as the strip under the host's dial; else it is whole and shows
    /// the speed.
    pub pieces: bool,
    /// For the pieces, where the revs are known.
    pub revs: Option<Revs>,
    /// In the unit it is shown in, as the vehicle's top speed.
    pub speed: u32,
    pub top: u32,
    pub mph: bool,
    pub gear: Gear,
    /// How many forward gears it has (0 or 1: none to choose from) and which is in, 0 for none of them.
    pub gears: u8,
    pub engaged: u8,
    /// The engine is at its redline.
    pub late: bool,
    /// Percent.
    pub fuel: Option<u8>,
    pub engine: Option<u8>,
    /// Where some is fitted, and whether it is on.
    pub nitrous: Option<u8>,
    pub boosting: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Revs {
    /// Parts of the scale in 240: where they are, and where the redline is.
    pub now: u8,
    pub red: u8,
    /// The scale's end.
    pub thousands: u8,
}

impl Revs {
    /// The host's scale.
    fn of(rpm: f32, redline: f32) -> Option<Revs> {
        if redline < 1000.0 || rpm < 0.0 {
            return None;
        }
        let thousands = libm::ceilf(redline * 1.12 / 1000.0).min(99.0);
        let part = |v: f32| libm::roundf((v / (thousands * 1000.0)).clamp(0.0, 1.0) * 240.0) as u8;
        Some(Revs { now: part(rpm), red: part(redline), thousands: thousands as u8 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Gear {
    Off,
    Letter(char),
}

/// One of the game's own drawing calls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Draw {
    Clear,
    Fill(u32, f32),
    End,
    /// A line's width, colour and alpha.
    Pen(f32, u32, f32),
    NoPen,
    Move(f32, f32),
    Line(f32, f32),
    /// Bent towards the first point.
    Bend(f32, f32, f32, f32),
}

/// The map's frame, seen from outside.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Map {
    left: f32,
    right: f32,
    top: f32,
    bottom: f32,
    round: f32,
    /// To the smaller of the game's two sizes.
    scale: f32,
}

impl Map {
    const LEFT: f32 = 42.45;
    const SMALL: f32 = 445.62;
    const LARGE: f32 = 598.0;
    const BOTTOM: f32 = 1403.35;

    /// The one that ends at `right`, in parts of the picture's height as it was measured (to a line or two: the
    /// game's own two sizes are known better).
    pub fn ending_at(right: Option<f32>) -> Map {
        let measured = right.map_or(Self::SMALL, |r| r * 1440.0);
        let near = |known: f32| (measured - known).abs() < 6.0;
        let right = if near(Self::SMALL) { Self::SMALL } else if near(Self::LARGE) { Self::LARGE } else { measured };
        let scale = (right - Self::LEFT) / (Self::SMALL - Self::LEFT);
        Map { left: Self::LEFT, right, top: Self::BOTTOM - 225.0 * scale, bottom: Self::BOTTOM, round: 22.6 * scale, scale }
    }
}

type Col = [f32; 3];
type At = (f32, f32);

const fn rgb(r: u8, g: u8, b: u8) -> Col {
    [r as f32, g as f32, b as f32]
}

// The host's gauge has the same ones.
const INK: Col = rgb(240, 243, 248);
const SOFT: Col = rgb(214, 219, 228);
const PAPER: Col = rgb(255, 255, 255);
const DARK: Col = rgb(26, 30, 40);
const RED: Col = rgb(232, 64, 76);
const AMBER: Col = rgb(255, 186, 84);
/// The arc's two ends.
const PINK: Col = rgb(255, 60, 150);
const ORANGE: Col = rgb(255, 172, 72);
/// The nitrous, and while it is on, as the host's other styles have it.
const NITROUS: Col = rgb(84, 168, 255);
const BOOST: Col = rgb(170, 220, 255);
const GLASS: Col = rgb(40, 36, 52);
const GLASS_PART: f32 = 0.66;
const FRAME_PART: f32 = 0.30;
const TRACK: Col = rgb(18, 18, 36);
const TRACK_PART: f32 = 0.82;

fn whole(c: Col) -> u32 {
    c.iter().fold(0, |all, v| all << 8 | (v.clamp(0.0, 255.0) + 0.5) as u32)
}

fn mix(a: Col, b: Col, t: f32) -> Col {
    let t = t.clamp(0.0, 1.0);
    core::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
}

impl Shown {
    fn unit(&self) -> &'static str {
        match (self.kind, self.mph) {
            (Kind::Boat | Kind::JetSki, _) => "kn",
            (_, true) => "mph",
            _ => "km/h",
        }
    }

    /// The arc's end and the step between its marks, as the host's dial has them.
    fn scale(&self) -> (f32, f32) {
        let km = if self.mph { 1.609_344 } else { 1.0 };
        let top = if self.top > 0 { self.top as f32 * 1.12 } else { 240.0 / km }.max(60.0 / km);
        let step = [10.0, 20.0, 25.0, 40.0, 50.0, 60.0, 80.0, 100.0].into_iter().find(|s| libm::ceilf(top / s) <= 9.0).unwrap_or(200.0);
        (libm::ceilf(top / step) * step, step)
    }
}

#[derive(Clone, Copy)]
enum Icon {
    Pump,
    Engine,
    Bottle,
}

struct Sketch {
    out: Vec<Draw>,
}

impl Sketch {
    fn filled(&mut self, c: Col, a: f32, shape: impl FnOnce(&mut Vec<Draw>)) {
        self.out.push(Draw::Fill(whole(c), a));
        shape(&mut self.out);
        self.out.push(Draw::End);
    }

    fn lined(&mut self, wide: f32, c: Col, a: f32, shape: impl FnOnce(&mut Vec<Draw>)) {
        self.out.push(Draw::Pen(wide, whole(c), a));
        shape(&mut self.out);
        self.out.push(Draw::NoPen);
    }

    /// Text `size` tall, its digits' middle at `y` and its own at `x`.
    fn text(&mut self, text: &[char], font: &Font, size: f32, (x, y): At, c: Col, a: f32) {
        let k = size / font.em;
        let letters = || text.iter().filter_map(|&c| font.glyphs.iter().find(|g| g.0 == c));
        let wide: f32 = letters().map(|g| f32::from(g.1) * k).sum();
        let (mut x, base) = (x - wide / 2.0, y + font.tall * k / 2.0);
        self.filled(c, a, |out| {
            for g in letters() {
                outline(g.2, (x, base), k, Draw::Fill(whole(c), a), out);
                x += f32::from(g.1) * k;
            }
        });
    }

    /// An icon's lines, on a field 24 wide, in the middle of (`x`, `y`).
    fn icon(&mut self, icon: Icon, (x, y): At, size: f32, c: Col) {
        const PUMP: [&[At]; 3] = [
            &[(4.0, 21.0), (4.0, 3.0), (6.0, 1.0), (13.0, 1.0), (15.0, 3.0), (15.0, 21.0), (2.0, 21.0)],
            &[(7.0, 5.0), (12.0, 5.0), (12.0, 10.0), (7.0, 10.0), (7.0, 5.0)],
            &[(15.0, 11.0), (17.5, 11.5), (19.0, 13.0), (19.0, 17.0), (21.0, 19.0), (23.0, 17.0), (23.0, 8.0), (19.0, 4.0)],
        ];
        const ENGINE: [&[At]; 2] = [
            &[
                (4.0, 7.0), (8.0, 7.0), (8.0, 3.0), (16.0, 3.0), (16.0, 7.0), (19.0, 7.0), (19.0, 11.0), (23.0, 11.0), (23.0, 17.0), (19.0, 17.0), (19.0, 21.0), (8.0, 21.0),
                (4.0, 17.0), (4.0, 7.0),
            ],
            &[(0.0, 9.0), (0.0, 16.0)],
        ];
        const BOTTLE: [&[At]; 3] = [
            &[(6.0, 21.0), (6.0, 9.0), (9.0, 6.0), (15.0, 6.0), (18.0, 9.0), (18.0, 21.0), (6.0, 21.0)],
            &[(12.0, 6.0), (12.0, 1.0), (17.0, 1.0)],
            &[(6.0, 13.0), (18.0, 13.0)],
        ];
        let k = size / 24.0;
        self.lined(2.6 * k, c, 1.0, |out| {
            let parts = match icon {
                Icon::Pump => &PUMP[..],
                Icon::Engine => &ENGINE[..],
                Icon::Bottle => &BOTTLE[..],
            };
            for part in parts {
                path(out, part.iter().map(|&(a, b)| (x + (a - 12.0) * k, y + (b - 11.0) * k)));
            }
        });
    }
}

/// Lines from point to point.
fn path(out: &mut Vec<Draw>, points: impl Iterator<Item = At>) {
    for (i, (x, y)) in points.enumerate() {
        out.push(if i == 0 { Draw::Move(x, y) } else { Draw::Line(x, y) });
    }
}

/// A closed outline of corners, each rounded by its last number.
fn rounded(out: &mut Vec<Draw>, corners: &[(f32, f32, f32)]) {
    let begin = out.len();
    for (i, &(x, y, r)) in corners.iter().enumerate() {
        let before = corners[(i + corners.len() - 1) % corners.len()];
        let after = corners[(i + 1) % corners.len()];
        corner(out, (before.0, before.1), (x, y), (after.0, after.1), r);
    }
    if let Some(&Draw::Line(x, y)) = out.get(begin) {
        out[begin] = Draw::Move(x, y);
        out.push(Draw::Line(x, y));
    }
}

fn boxed(out: &mut Vec<Draw>, (x0, y0, x1, y1): (f32, f32, f32, f32), r: f32) {
    rounded(out, &[(x0, y0, r), (x1, y0, r), (x1, y1, r), (x0, y1, r)]);
}

/// Along `on` from one part of it, where the drawing is, to another, in bends through its own points.
fn bent(out: &mut Vec<Draw>, on: impl Fn(f32) -> At, from: f32, to: f32) {
    let n = libm::ceilf((to - from).abs() / 0.09).max(1.0);
    let step = (to - from) / n;
    for i in 0..n as u32 {
        let f = from + step * i as f32;
        let (a, m, b) = (on(f), on(f + step / 2.0), on(f + step));
        out.push(Draw::Bend(2.0 * m.0 - (a.0 + b.0) / 2.0, 2.0 * m.1 - (a.1 + b.1) / 2.0, b.0, b.1));
    }
}

/// A disc in so many bends.
fn disc(out: &mut Vec<Draw>, at: At, r: f32, n: u8) {
    let on = |a: f32| (at.0 + r * libm::cosf(a), at.1 + r * libm::sinf(a));
    let step = core::f32::consts::TAU / f32::from(n);
    let far = 1.0 / libm::cosf(step / 2.0);
    out.push(Draw::Move(at.0 + r, at.1));
    for i in 0..n {
        let (m, p) = (on((i as f32 + 0.5) * step), on((i + 1) as f32 * step));
        out.push(Draw::Bend(at.0 + (m.0 - at.0) * far, at.1 + (m.1 - at.1) * far, p.0, p.1));
    }
}

/// A letter's outline from its numbers, `fill` being the one it is drawn with.
fn outline(steps: &[i16], (x, base): At, k: f32, fill: Draw, out: &mut Vec<Draw>) {
    let mut rest = steps;
    while let Some((&step, more)) = rest.split_first() {
        if step == 3 {
            out.extend([Draw::End, fill]);
            rest = more;
            continue;
        }
        let n = if step == 2 { 4 } else { 2 };
        let Some((p, after)) = more.split_at_checked(n) else { return };
        let at = |i: usize| (x + f32::from(p[i]) * k, base - f32::from(p[i + 1]) * k);
        let (a, b) = at(0);
        out.push(match step {
            0 => Draw::Move(a, b),
            1 => Draw::Line(a, b),
            _ => Draw::Bend(a, b, at(2).0, at(2).1),
        });
        rest = after;
    }
}

/// A line to where the corner at `at` begins to be round by `r`, and round it (in two bends).
fn corner(path: &mut Vec<Draw>, from: At, at: At, to: At, r: f32) {
    let towards = |p: At| {
        let (x, y) = (p.0 - at.0, p.1 - at.1);
        let far = libm::sqrtf(x * x + y * y);
        if far > 0.0 { (x / far, y / far, far) } else { (0.0, 0.0, 0.0) }
    };
    let (a, b) = (towards(from), towards(to));
    let r = r.min(a.2).min(b.2);
    // All the corners are right angles.
    if r <= 0.0 || (a.0 * b.0 + a.1 * b.1).abs() > 0.01 {
        path.push(Draw::Line(at.0, at.1));
        return;
    }
    let on = |u: f32, v: f32| (at.0 + (a.0 * u + b.0 * v) * r, at.1 + (a.1 * u + b.1 * v) * r);
    let near = 1.0 - core::f32::consts::FRAC_1_SQRT_2;
    let bend = 1.0 - (core::f32::consts::SQRT_2 - 1.0);
    let ((x0, y0), (cx, cy), (mx, my), (dx, dy), (x1, y1)) = (on(1.0, 0.0), on(bend, 0.0), on(near, near), on(0.0, bend), on(0.0, 1.0));
    path.extend([Draw::Line(x0, y0), Draw::Bend(cx, cy, mx, my), Draw::Bend(dx, dy, x1, y1)]);
}

/// What `percent` of petrol, or of an engine, looks like.
fn level_colour(percent: u8) -> Col {
    match percent {
        0..=12 => RED,
        13..=25 => AMBER,
        _ => INK,
    }
}

/// The plate's outer edge and the arc's, from the arc's middle.
const EDGE: f32 = 134.35;
const ROUND: f32 = 119.0;
/// How thick the arc is where it begins and where it ends. It grows inwards: its outer side goes straight up beside
/// the plate's edge, and its inner one goes on round, so that it still looks like a dial's (asymm's idea).
const THIN: f32 = 5.0;
const THICK: f32 = 19.0;
/// Where the arc begins, below, in degrees; and how far it goes on straight up, beside the plate's edge.
const FROM: f32 = 87.0;
const UP: f32 = 62.0;
/// All of its way.
const LONG: f32 = ROUND * FROM * core::f32::consts::PI / 180.0 + UP;
/// So many even pieces make its change of colour.
const PIECES: u32 = 16;

fn thick(f: f32) -> f32 {
    THIN + (THICK - THIN) * f * (0.8 + 0.2 * f)
}

/// The way of the arc's outer side, as the plate's edge goes: round the plate's lower corner, then straight up.
struct Way {
    /// The corner's middle.
    at: At,
    z: f32,
}

impl Way {
    /// Where the part `f` of the way is, `off` outside it.
    fn on(&self, f: f32, off: f32) -> At {
        let gone = f * LONG;
        let (a, up) = ((FROM.to_radians() - gone / ROUND).max(0.0), (gone - (LONG - UP)).max(0.0));
        let r = ROUND + off;
        (self.at.0 + r * libm::cosf(a) * self.z, self.at.1 + (r * libm::sinf(a) - up) * self.z)
    }

    /// Where its inner side is.
    fn inner(&self, f: f32) -> At {
        self.on(f, -thick(f))
    }

    /// From the arc's inner side straight away from it, `far` and `long` further: a mark.
    fn mark(&self, f: f32, far: f32, long: f32) -> [At; 2] {
        let ((x, y), (a, b)) = (self.inner(f), (self.inner(f - 0.01), self.inner(f + 0.01)));
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let k = self.z / libm::hypotf(dx, dy);
        [far, far + long].map(|r| (x + dy * k * r, y - dx * k * r))
    }

    /// The arc's piece from one part of the way to another.
    fn piece(&self, out: &mut Vec<Draw>, from: f32, to: f32) {
        let outer = |f: f32| self.on(f, 0.0);
        let inner = |f: f32| self.inner(f);
        let ((x, y), (u, v)) = (outer(from), inner(to));
        out.push(Draw::Move(x, y));
        bent(out, outer, from, to);
        out.push(Draw::Line(u, v));
        bent(out, inner, to, from);
        out.push(Draw::Line(x, y));
    }
}

/// The arc in slanted pieces, as the strip for the revs under the host's dial and in its colours: lit up to the revs,
/// amber before the redline and red from there on; where there are none, up to the speed, `part` of its scale.
fn pieces(k: &mut Sketch, s: &Shown, way: &Way, part: f32) {
    const N: u32 = 30;
    /// Of a piece's place, what is the gap to the next.
    const GAP: f32 = 0.3;
    /// Its inner end is ahead of its outer one by so much of its length.
    const LEAN: f32 = 0.36;
    let (lit, red) = s.revs.map_or((part, 2.0), |r| (f32::from(r.now) / 240.0, f32::from(r.red) / 240.0));
    let amber = if red > 1.0 { 1.0 } else { red - 0.14 };
    // So that the last one's inner end is at the arc's end.
    let all = 1.0 - LEAN * THICK / LONG;
    let lit = lit * N as f32;
    let middle = |i: u32| (i as f32 + 0.5) / N as f32;
    let shape = |out: &mut Vec<Draw>, i: u32| {
        let (from, to) = (i as f32 / N as f32 * all, (i as f32 + 1.0 - GAP) / N as f32 * all);
        let lean = |f: f32| f + LEAN * thick(f) / LONG;
        path(out, [way.on(from, 0.0), way.on(to, 0.0), way.inner(lean(to)), way.inner(lean(from)), way.on(from, 0.0)].into_iter());
    };
    for (c, a, reds) in [(INK, 0.2, false), (RED, 0.38, true)] {
        k.filled(c, a, |out| (0..N).filter(|&i| (middle(i) >= red) == reds && i as f32 + 1.0 > lit).for_each(|i| shape(out, i)));
    }
    let colour = |f: f32| {
        if f >= red {
            RED
        } else if f >= amber {
            AMBER
        } else {
            mix(PINK, ORANGE, f / amber)
        }
    };
    // Those next to each other in one colour as long as it can't be told, and the last one as far as it is lit.
    let whole_ones = (lit as u32).min(N);
    let mut i = 0;
    while i < whole_ones {
        let c = colour(middle(i));
        let alike = |j: u32| j < whole_ones && colour(middle(j)).iter().zip(c).all(|(a, b)| (a - b).abs() < 9.0);
        let end = (i + 1..N + 1).find(|&j| !alike(j)).unwrap_or(N);
        k.filled(c, 1.0, |out| (i..end).for_each(|i| shape(out, i)));
        i = end;
    }
    if whole_ones < N && lit > whole_ones as f32 {
        k.filled(colour(middle(whole_ones)), lit - whole_ones as f32, |out| shape(out, whole_ones));
    }
    // The thousands, every other one, or every fifth of many.
    if let Some(r) = s.revs {
        for t in (0..=r.thousands).step_by(match r.thousands {
            0..=10 => 2,
            11..=20 => 5,
            _ => 20,
        }) {
            let f = f32::from(t) / f32::from(r.thousands);
            let [at, _] = way.mark(f * all, 9.5, 0.0);
            let digits: Vec<char> = alloc::format!("{t}").chars().collect();
            let c = if f >= red { mix(RED, PAPER, 0.25) } else { SOFT };
            k.text(&digits, glyphs::font(), 11.0 * way.z, at, c, 1.0);
        }
    }
}

/// The drawing of `s`, to put in place of the last one.
pub fn draw(s: &Shown, m: &Map) -> Vec<Draw> {
    let mut k = Sketch { out: Vec::with_capacity(700) };
    k.out.push(Draw::Clear);
    let z = m.scale;
    // From the arc's middle, right and down, as the smaller map has it.
    let (cx, cy) = (m.right + 13.0 * z, m.bottom - 134.35 * z);
    let at = |x: f32, y: f32| (cx + x * z, cy + y * z);
    let font = glyphs::font();

    // The plate: the map's glass and its light frame.
    let edge = cx + EDGE * z;
    let corners = [
        (m.right - m.round, m.top, 0.0),
        (edge, m.top, 21.3 * z),
        (edge, m.bottom, EDGE * z),
        (m.right - m.round, m.bottom, 0.0),
        (m.right, m.bottom, m.round),
        (m.right, m.top, m.round),
    ];
    let plate = |out: &mut Vec<Draw>| rounded(out, &corners);
    k.filled(GLASS, GLASS_PART, plate);
    k.lined(1.6, PAPER, FRAME_PART, plate);

    // The petrol and the engine side by side over the arc, the nitrous under them.
    let nitrous = if s.boosting { BOOST } else { NITROUS };
    for (level, icon, x, y, long) in [(s.fuel, Icon::Pump, 0.0, -73.0, 34.0), (s.engine, Icon::Engine, 58.0, -73.0, 34.0), (s.nitrous, Icon::Bottle, 0.0, -53.0, 60.0)] {
        let Some(p) = level else { continue };
        let c = if matches!(icon, Icon::Bottle) { nitrous } else { level_colour(p) };
        k.icon(icon, at(x + 6.5, y), 13.0 * z, c);
        let ((x0, y0), (x1, y1)) = (at(x + 18.0, y - 2.0), at(x + 18.0 + long, y + 2.0));
        k.filled(INK, 0.2, |out| boxed(out, (x0, y0, x1, y1), 2.0 * z));
        if p > 0 {
            k.filled(c, 1.0, |out| boxed(out, (x0, y0, x0 + (x1 - x0) * f32::from(p.max(8)) / 100.0, y1), 2.0 * z));
        }
    }

    // The arc: its track, what is filled of it, its marks and the white knob at the tip.
    let (max, step) = s.scale();
    let part = (s.speed as f32 / max).clamp(0.0, 1.0);
    let way = Way { at: (cx, cy), z };
    if s.pieces {
        pieces(&mut k, s, &way, part);
    } else {
        k.filled(TRACK, TRACK_PART, |out| way.piece(out, 0.0, 1.0));
        for i in 0..PIECES {
            let (from, to) = (i as f32 / PIECES as f32, (i as f32 + 1.0) / PIECES as f32);
            if from >= part {
                break;
            }
            // Each goes on under the next, or a hair of the track would show between them.
            let to = (to + 0.4 / PIECES as f32).min(part);
            k.filled(mix(PINK, ORANGE, i as f32 / (PIECES - 1) as f32), 1.0, |out| way.piece(out, from, to));
        }
        let marks = libm::roundf(max / step) as u32 * 2;
        // The scale's own, and between two of them a shorter one.
        for (first, long, wide) in [(0, 7.0, 2.0), (1, 4.0, 1.3)] {
            k.lined(wide * z, INK, 0.6, |out| {
                for i in (first..=marks).step_by(2) {
                    path(out, way.mark(i as f32 / marks as f32, 4.0, long).into_iter());
                }
            });
        }
    }
    // The gears, a point each between the arc and the edge, and the one that is in.
    if s.gears >= 2 {
        let at = |i: u8| way.on(0.06 + 0.88 * f32::from(i - 1) / f32::from(s.gears - 1), 6.0);
        // One fill for those that look alike: each costs calls.
        for (c, a, r, from, to) in [(INK, 0.65, 2.3, 1, s.engaged), (ORANGE, 1.0, 3.8, s.engaged, s.engaged + 1), (INK, 0.3, 2.3, s.engaged + 1, s.gears + 1)] {
            let from = from.max(1);
            if from < to {
                k.filled(c, a, |out| (from..to).for_each(|i| disc(out, at(i), r * z, 5)));
            }
        }
    }
    if !s.pieces {
        let tip = way.on(part, -thick(part) / 2.0);
        k.filled(DARK, 0.92, |out| disc(out, tip, 7.8 * z, 8));
        k.filled(PAPER, 1.0, |out| disc(out, tip, 5.4 * z, 8));
    }

    // The speed, its unit and the gear in its box.
    let digits: Vec<char> = alloc::format!("{}", s.speed).chars().collect();
    k.text(&digits, font, 46.0 * z, at(41.0, -8.0), INK, 1.0);
    let unit: Vec<char> = s.unit().chars().collect();
    k.text(&unit, font, 14.0 * z, at(41.0, 23.0), SOFT, 1.0);
    let ((x0, y0), (x1, y1)) = (at(23.0, 39.0), at(59.0, 67.0));
    let (letters, reverse) = match s.gear {
        Gear::Off => (&['O', 'F', 'F'][..], false),
        Gear::Letter(ref c) => (core::slice::from_ref(c), *c == 'R'),
    };
    let fill = if reverse || s.late { RED } else { ORANGE };
    let fill = mix(fill, PAPER, 0.35);
    k.filled(fill, 0.96, |out| boxed(out, (x0, y0, x1, y1), 8.0 * z));
    k.lined(1.8 * z, DARK, 0.9, |out| boxed(out, (x0, y0, x1, y1), 8.0 * z));
    // Not see-through: a letter's parts lie over each other.
    let (size, ink) = if letters.len() > 1 { (14.0, mix(DARK, fill, 0.35)) } else { (21.0, DARK) };
    k.text(letters, font, size * z, at(41.0, 53.0), ink, 1.0);
    k.out
}

/// Whether a vehicle of this kind has such a gauge: an aircraft needs its height and its climb.
pub fn fits(kind: Kind) -> bool {
    !matches!(kind, Kind::Helicopter | Kind::Plane)
}

/// The speed as it is shown, from m/s.
pub fn speed_shown(kind: Kind, mph: bool, speed: f32) -> u32 {
    let per = match kind {
        Kind::Boat | Kind::JetSki => 1.943_844,
        _ if mph => 2.236_936,
        _ => 3.6,
    };
    libm::roundf(speed.max(0.0) * per).min(999.0) as u32
}

pub fn from_reading(r: &speedo::Reading<'_>, gears: i32, meters: &speedo::Meters, pieces: bool) -> Shown {
    let on = |bit: u32| r.flags & bit != 0;
    let mph = on(speedo::MPH);
    let speed = speed_shown(r.kind, mph, r.speed);
    let percent = |v: Option<f32>| v.map(|v| libm::roundf(v.clamp(0.0, 1.0) * 100.0) as u8);
    // As the host's box has it.
    let gear = match r.gear {
        _ if r.kind == Kind::Bicycle => Gear::Letter('D'),
        _ if speed == 0 && !on(speedo::ENGINE_ON) => Gear::Off,
        _ if on(speedo::REVERSING) => Gear::Letter('R'),
        _ if on(speedo::IN_PARK) => Gear::Letter('P'),
        -1 => Gear::Letter('R'),
        0 => Gear::Letter('N'),
        n @ 1..=9 => Gear::Letter(char::from_digit(n as u32, 10).unwrap_or('D')),
        _ => Gear::Letter('D'),
    };
    Shown {
        kind: r.kind,
        pieces,
        // An electric car's say nothing to who drives it.
        revs: if pieces && !meters.electric { Revs::of(r.rpm, r.redline) } else { None },
        speed,
        top: speed_shown(r.kind, mph, r.top),
        mph,
        gear,
        gears: gears.clamp(0, 9) as u8,
        engaged: if matches!(gear, Gear::Letter('1'..='9')) { r.gear.clamp(0, 9) as u8 } else { 0 },
        late: r.redline >= 1000.0 && r.rpm >= r.redline * 0.97,
        fuel: percent(meters.fuel),
        engine: percent(meters.engine),
        nitrous: percent(meters.nitrous),
        boosting: meters.boosting,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn driven() -> Shown {
        Shown { kind: Kind::SuperCar, pieces: false, revs: None, speed: 128, top: 284, mph: false, gear: Gear::Letter('4'), gears: 6, engaged: 4, late: false, fuel: Some(62), engine: Some(88), nitrous: Some(75), boosting: false }
    }

    fn points(draws: &[Draw]) -> Vec<At> {
        draws
            .iter()
            .flat_map(|d| match *d {
                Draw::Move(x, y) | Draw::Line(x, y) => Vec::from([(x, y)]),
                Draw::Bend(a, b, x, y) => Vec::from([(a, b), (x, y)]),
                _ => Vec::new(),
            })
            .collect()
    }

    /// Whatever is driven, however it stands.
    fn odd() -> [Shown; 8] {
        [
            Shown { pieces: true, revs: Revs::of(20_000.0, 7200.0), nitrous: Some(100), ..driven() },
            Shown { pieces: true, revs: Revs::of(16_000.0, 16_000.0), gears: 6, ..driven() },
            Shown { pieces: true, ..driven() },
            driven(),
            Shown { kind: Kind::Bicycle, speed: 0, top: 0, gear: Gear::Off, gears: 0, engaged: 0, fuel: None, engine: None, nitrous: None, ..driven() },
            Shown { speed: 999, gears: 9, engaged: 9, boosting: true, late: true, fuel: Some(0), engine: Some(100), ..driven() },
            Shown { kind: Kind::Boat, gear: Gear::Letter('P'), engine: None, ..driven() },
            Shown { mph: true, speed: 1, top: 700, gear: Gear::Letter('R'), fuel: Some(3), ..driven() },
        ]
    }

    /// Every fill and every pen is put away, and nothing is drawn with neither.
    #[test]
    fn what_is_begun_is_ended() {
        for s in odd() {
            let draws = draw(&s, &Map::ending_at(None));
            assert_eq!(draws[0], Draw::Clear);
            let (mut fill, mut pen) = (false, false);
            for d in &draws[1..] {
                match d {
                    Draw::Clear => panic!("cleared again"),
                    Draw::Fill(..) => assert!(!core::mem::replace(&mut fill, true) && !pen),
                    Draw::End => assert!(core::mem::replace(&mut fill, false)),
                    Draw::Pen(..) => assert!(!core::mem::replace(&mut pen, true) && !fill),
                    Draw::NoPen => assert!(core::mem::replace(&mut pen, false)),
                    _ => assert!(fill != pen, "drawn with nothing"),
                }
            }
            assert!(!fill && !pen);
            // The pieces need more, a third over the whole arc in what is usually driven.
            assert!(draws.len() < if s.pieces { 900 } else { 750 }, "{} calls", draws.len());
        }
    }

    /// On the screen, with either map, and all of it numbers.
    #[test]
    fn it_stays_on_the_screen() {
        for right in [None, Some(0.3095), Some(0.4150)] {
            for s in odd() {
                for (x, y) in points(&draw(&s, &Map::ending_at(right))) {
                    assert!((0.0..=2560.0).contains(&x) && (900.0..=1440.0).contains(&y), "{right:?}: {x} {y}");
                }
            }
        }
    }

    /// The map hides what is under it, and is seen through: nothing is drawn there but what rounds its corners.
    #[test]
    fn nothing_is_under_the_map() {
        for right in [Some(0.3095), Some(0.4150)] {
            let m = Map::ending_at(right);
            for (x, y) in points(&draw(&driven(), &m)) {
                let (dx, dy) = ((x - m.left).min(m.right - x), (y - m.top).min(m.bottom - y));
                assert!(dx.min(dy) < 0.31 * m.round, "{x} {y}");
            }
        }
    }

    /// Its marks are on its inner side, as far from it as they should be, and point into the dial.
    #[test]
    fn the_marks_are_inside() {
        let way = Way { at: (0.0, 0.0), z: 1.0 };
        for i in 0..=20 {
            let f = i as f32 / 20.0;
            let ((x, y), [a, b]) = (way.inner(f), way.mark(f, 4.0, 7.0));
            assert!((libm::hypotf(a.0 - x, a.1 - y) - 4.0).abs() < 0.01 && (libm::hypotf(b.0 - x, b.1 - y) - 11.0).abs() < 0.01);
            assert!(b.0 < x + 0.5 && b.0 > -5.0 && b.1 < 120.0, "{f}: {b:?}");
        }
    }

    /// The arc is as far from the plate's edge everywhere: round the corner and up the side.
    #[test]
    fn the_arc_follows_the_edge() {
        for right in [Some(0.3095), Some(0.4150)] {
            let m = Map::ending_at(right);
            let way = Way { at: (m.right + 13.0 * m.scale, m.bottom - EDGE * m.scale), z: m.scale };
            // The edge in short steps.
            let (mut edge, mut last) = (Vec::new(), (0.0, 0.0));
            for d in &draw(&driven(), &m)[2..] {
                let (c, to) = match *d {
                    Draw::Move(x, y) => ((x, y), (x, y)),
                    Draw::Line(x, y) => (((last.0 + x) / 2.0, (last.1 + y) / 2.0), (x, y)),
                    Draw::Bend(a, b, x, y) => ((a, b), (x, y)),
                    _ => break,
                };
                for i in 0..=200 {
                    let t = i as f32 / 200.0;
                    let on = |a: f32, b: f32, c: f32| (1.0 - t) * (1.0 - t) * a + 2.0 * t * (1.0 - t) * b + t * t * c;
                    edge.push((on(last.0, c.0, to.0), on(last.1, c.1, to.1)));
                }
                last = to;
            }
            // Not its side along the map.
            edge.retain(|e| e.0 >= way.at.0);
            for i in 0..=50 {
                let (x, y) = way.on(i as f32 / 50.0, 0.0);
                let far = edge.iter().map(|e| libm::hypotf(e.0 - x, e.1 - y)).fold(f32::MAX, f32::min) / m.scale;
                assert!((far - (EDGE - ROUND)).abs() < 0.5, "{i}: {far}");
            }
        }
    }

    #[test]
    fn the_map_has_the_games_two_sizes() {
        assert_eq!(Map::ending_at(None), Map::ending_at(Some(446.0 / 1440.0)));
        let large = Map::ending_at(Some(599.2 / 1440.0));
        assert_eq!((large.right, large.bottom), (598.0, 1403.35));
        assert!((large.scale - 1.378).abs() < 0.001);
    }

    #[test]
    fn the_revs_scale_goes_past_the_redline() {
        assert_eq!(Revs::of(5400.0, 7200.0), Some(Revs { now: 144, red: 192, thousands: 9 }));
        assert_eq!((Revs::of(3000.0, 0.0), Revs::of(-1.0, 7200.0)), (None, None), "not known");
    }

    #[test]
    fn the_scale_goes_past_the_top_speed() {
        assert_eq!(driven().scale(), (320.0, 40.0));
        for top in [0, 40, 97, 160, 221, 284, 330, 500, 999] {
            for mph in [false, true] {
                let (max, step) = Shown { top, mph, ..driven() }.scale();
                assert!(max >= top as f32 && max / step <= 9.0 && (max / step).fract() == 0.0, "{top}: {max} {step}");
            }
        }
        assert_eq!((speed_shown(Kind::Car, false, 27.78), speed_shown(Kind::Car, true, 27.78), speed_shown(Kind::Boat, true, 10.0)), (100, 62, 19));
    }
}

/// Writes the drawings as SVG pictures into the folder `FORMS_OUT` names, to be looked at; with the letters in the
/// file `FORMS_LETTERS` (as the host sends them), if it is there.
#[cfg(test)]
#[test]
fn pictures_of_them() {
    extern crate std;
    use core::fmt::Write;
    let Some(folder) = std::env::var_os("FORMS_OUT") else { return };
    if let Some(file) = std::env::var_os("FORMS_LETTERS") {
        let bytes = std::fs::read(file).unwrap();
        let numbers: Vec<i16> = bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        assert!(glyphs::take(&numbers));
    }
    let d = tests::driven();
    let revs = |rpm: f32| Shown { pieces: true, revs: Revs::of(rpm, 7200.0), ..d };
    let all = [
        ("tours", revs(5400.0)),
        ("tours-fond", Shown { speed: 287, gear: Gear::Letter('6'), engaged: 6, boosting: true, late: true, fuel: Some(18), engine: Some(9), ..revs(7400.0) }),
        ("tours-ralenti", Shown { speed: 0, gear: Gear::Letter('P'), engaged: 0, nitrous: None, ..revs(850.0) }),
        ("roule", d),
        ("arret", Shown { speed: 0, gear: Gear::Letter('P'), engaged: 0, ..d }),
        ("fond", Shown { speed: 287, gear: Gear::Letter('6'), engaged: 6, boosting: true, late: true, fuel: Some(18), engine: Some(9), ..d }),
        ("coupe", Shown { speed: 0, gear: Gear::Off, engaged: 0, nitrous: None, ..d }),
        ("recule", Shown { speed: 16, mph: true, gear: Gear::Letter('R'), engaged: 0, ..d }),
        ("bateau", Shown { kind: Kind::Boat, speed: 39, top: 60, gear: Gear::Letter('N'), gears: 1, engaged: 0, nitrous: None, ..d }),
        ("velo", Shown { kind: Kind::Bicycle, speed: 27, top: 0, gear: Gear::Letter('D'), gears: 0, engaged: 0, nitrous: None, fuel: None, engine: None, ..d }),
        ("moto", Shown { kind: Kind::Motorcycle, speed: 64, top: 210, gear: Gear::Letter('2'), engaged: 2, nitrous: None, ..d }),
    ];
    for (size, right) in [("petite", 446.0 / 1440.0), ("grande", 598.0 / 1440.0)] {
        for (name, s) in &all {
            let map = Map::ending_at(Some(right));
            let (mut path, mut svg, mut style) = (alloc::string::String::new(), alloc::string::String::new(), alloc::string::String::new());
            let draws = draw(s, &map);
            std::println!("{name}-{size}: {} calls", draws.len());
            for d in draws {
                match d {
                    Draw::Fill(c, a) => style = alloc::format!("fill=\"#{c:06x}\" fill-opacity=\"{a}\" fill-rule=\"evenodd\""),
                    Draw::Pen(w, c, a) => style = alloc::format!("fill=\"none\" stroke-linejoin=\"round\" stroke-linecap=\"round\" stroke=\"#{c:06x}\" stroke-opacity=\"{a}\" stroke-width=\"{w}\""),
                    Draw::End | Draw::NoPen => {
                        let _ = write!(svg, "<path d=\"{path}\" {style}/>");
                        path.clear();
                    }
                    Draw::Move(x, y) => _ = write!(path, "M{x:.2} {y:.2}"),
                    Draw::Line(x, y) => _ = write!(path, "L{x:.2} {y:.2}"),
                    Draw::Bend(a, b, x, y) => _ = write!(path, "Q{a:.2} {b:.2} {x:.2} {y:.2}"),
                    Draw::Clear => {}
                }
            }
            std::fs::write(std::path::Path::new(&folder).join(alloc::format!("{name}-{size}.svg")), svg).unwrap();
        }
    }
}
