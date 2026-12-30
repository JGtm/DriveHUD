//! Evail's DriveHUD on the screen: a gauge for the player's vehicle (`draw::gauge`) and the mod's
//! small menu above it, both on the glass of the title's own map (`glass.rs`), drawn over each
//! picture vodka presents (`present.rs`, hooked on DXGI). The host part (`host.rs`) says what they
//! show. While neither shows, a present only reads two flags.

pub mod aside;
mod glass;
pub mod gpu;
pub mod present;
pub mod rescue;

use crate::draw::{ListMenu, gauge};
use crate::port_map::Moved;
use gpu::Gpu as Host;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::{ID3D12GraphicsCommandList, ID3D12Resource};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;

/// The count of what was shown, over the menu and the gauge both: a new number is drawn anew.
static NUMBER: AtomicU64 = AtomicU64::new(0);
/// The menu shown, with its number.
static LIST: Mutex<Option<(u64, ListMenu)>> = Mutex::new(None);
static LIST_SHOWN: AtomicBool = AtomicBool::new(false);
/// The gauge shown, with its number.
static SPEED: Mutex<Option<(u64, gauge::Gauge)>> = Mutex::new(None);
static SPEED_SHOWN: AtomicBool = AtomicBool::new(false);
/// The gauge drawn by its thread: its number, the output height it was drawn for, the picture.
/// Cleared when it hides, so a vehicle's old gauge never shows for the next one.
static SPEED_DRAWN: Mutex<Option<(u64, u32, Arc<gauge::Rgba>)>> = Mutex::new(None);
/// The output height the present last drew the gauge at (0: not yet).
static SPEED_OUT_H: AtomicU32 = AtomicU32::new(0);
static SPEED_OUT_W: AtomicU32 = AtomicU32::new(0);
/// The place and size of both (the menu's Position and Size rows) as the mod writes them
/// ([`set_gauge_layout`]); 0: lower right, normal size.
static SPEED_LAYOUT: AtomicU32 = AtomicU32::new(0);
/// Where the player has put the gauge themselves ([`set_gauge_place`]); 0: nowhere. While they are at it it
/// shows whole ([`set_moving`]), and whether it would fade there for what the game shows.
static SPEED_PLACE: AtomicU32 = AtomicU32::new(0);
static MOVING: AtomicBool = AtomicBool::new(false);
static FADES_THERE: AtomicBool = AtomicBool::new(false);
/// How the gauge shows ([`set_gauge_look`]): how much of its glass is left out, and how much of all of it goes
/// while the vehicle is parked, a byte each in percent; and whether it is.
static SPEED_LOOK: AtomicU32 = AtomicU32::new(0);
static SPEED_PARKED: AtomicBool = AtomicBool::new(false);
/// Where the game's minimap ends, as the mod in the game measured it ([`set_minimap`]); 0: not known.
static MINIMAP: AtomicU32 = AtomicU32::new(0);
/// How the port draws the minimap ([`Moved::word`]).
static MOVED: AtomicU32 = AtomicU32::new(0);
/// How many readings the gauge has been given, and how many times it was hidden (a picture begun
/// before that is not kept).
static SPEED_GIVEN: AtomicU64 = AtomicU64::new(0);
static SPEED_HIDDEN: AtomicU64 = AtomicU64::new(0);
/// Wakes the gauge's drawing thread.
static GAUGE_DRAWER: OnceLock<std::sync::mpsc::Sender<()>> = OnceLock::new();

fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn next_number() -> u64 {
    NUMBER.fetch_add(1, Ordering::Relaxed) + 1
}

/// Shows the menu from the next present on, in place of the one shown.
pub fn show_list(menu: ListMenu) {
    *held(&LIST) = Some((next_number(), menu));
    LIST_SHOWN.store(true, Ordering::Release);
}

/// Shows no menu from the next present on.
pub fn hide_list() {
    LIST_SHOWN.store(false, Ordering::Release);
}

/// Shows a gauge from the next present on.
pub fn show_gauge(g: gauge::Gauge) {
    SPEED_PARKED.store(g.flags & gauge::PARKED != 0, Ordering::Relaxed);
    *held(&SPEED) = Some((next_number(), g));
    SPEED_GIVEN.fetch_add(1, Ordering::Relaxed);
    wake_gauge_drawer();
    SPEED_SHOWN.store(true, Ordering::Release);
}

/// Shows no gauge from the next present on.
pub fn hide_speed() {
    SPEED_SHOWN.store(false, Ordering::Release);
    SPEED_HIDDEN.fetch_add(1, Ordering::AcqRel);
    *held(&SPEED) = None;
    *held(&SPEED_DRAWN) = None;
}

/// Whether the gauge shows.
pub(crate) fn gauge_shown() -> bool {
    SPEED_SHOWN.load(Ordering::Acquire)
}

/// Whether the menu shows, which stands right above the gauge's corner.
pub(crate) fn menu_shown() -> bool {
    LIST_SHOWN.load(Ordering::Acquire)
}

/// Whether [`record`] has anything to draw.
pub(crate) fn shown() -> bool {
    menu_shown() || gauge_shown()
}

/// Whether the speedometer makes way by itself for what the game shows while `held` ([`aside`]), or stands
/// where that does not come; if not, it is to be hidden meanwhile.
pub fn gauge_makes_way(held: aside::Held) -> bool {
    let (l, out) = (Layout::now(), out_size());
    let corner = l.in_corner(out);
    let by_itself = aside::held(if corner { held } else { aside::Held::Nothing });
    !l.near_corner(out) || corner && by_itself || aside::watching(Instant::now())
}

/// The output the gauge was last drawn on (0 none yet).
fn out_size() -> (u32, u32) {
    (SPEED_OUT_W.load(Ordering::Relaxed), SPEED_OUT_H.load(Ordering::Relaxed))
}

/// The left edge of the gauge's corner, in parts of the output's width, where only the mod in the game
/// can say what the game shows there: a 4K picture as wide as the game's HUD (16:9).
pub fn corner_to_ask() -> Option<f32> {
    let out = [&SPEED_OUT_W, &SPEED_OUT_H].map(|n| n.load(Ordering::Relaxed));
    if !gauge_shown() || !aside::asks(out[1]) || out[0].abs_diff(out[1] * 16 / 9) > out[0] / 50 {
        return None;
    }
    placed(out.into()).filter(|(_, room)| *room > 0).map(|([x, ..], _)| x as f32 / out[0] as f32)
}

/// What it says: the upper edge, in parts of the height.
pub fn corner_told(top: Option<f32>) {
    aside::told(top);
}

/// Where the gauge stands on an output of `out` (unlifted), and the lines above it that it may go
/// up into; `None` until it is drawn.
pub(crate) fn look_rect([width, height]: [u32; 2]) -> Option<([u32; 4], u32)> {
    let a = area(width, height);
    placed((width, height)).map(|([x, y, w, h], room)| {
        let ((x, y), [w, h]) = (a.at([width, height], (x, y)), a.squeezed([width, height], [w, h]));
        ([x, y, w, h], a.squeezed([width, height], [0, room])[1])
    })
}

/// As [`look_rect`], on a picture of so many pixels that is shown as it is.
fn placed(out: (u32, u32)) -> Option<([u32; 4], u32)> {
    let (w, h) = held(&SPEED_DRAWN).as_ref().map(|(_, _, p)| (p.width, p.height))?;
    let l = Layout::now();
    let (x, y) = speed_at(out, (w, h), l);
    Some(([x, y, w, h], lift_room(y, out, l)))
}

/// The gauge's picture as drawn last.
fn drawn_picture() -> Option<Arc<gauge::Rgba>> {
    held(&SPEED_DRAWN).as_ref().map(|(_, _, p)| p.clone())
}

/// The part of the port's buffer that the game's picture is in.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Area {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

/// The gauge is laid out on the whole buffer, as if the window had its shape, and then goes where the game's
/// picture is, pressed together as that is: Windows stretches both back. (Only its place went there first, and
/// the gauge was drawn out over a third wider than it is on a wide screen, 2026-12-29.)
impl Area {
    fn size(self) -> [u32; 2] {
        [self.width, self.height]
    }

    /// How much lower the game's picture is than the buffer.
    fn low(self, height: u32) -> f32 {
        self.height as f32 / height.max(1) as f32
    }

    /// The place `at` of the whole buffer `out`, in this part of it.
    fn at(self, out: [u32; 2], at: (u32, u32)) -> (u32, u32) {
        let [x, y] = self.squeezed(out, at.into());
        (self.x + x, self.y + y)
    }

    /// So much of the whole buffer `out`, in this part of it.
    fn squeezed(self, out: [u32; 2], size: [u32; 2]) -> [u32; 2] {
        let [w, h] = self.size();
        let to = |n: u32, of: u32, all: u32| (n as f32 * of as f32 / all.max(1) as f32).round() as u32;
        [to(size[0], w, out[0]), to(size[1], h, out[1])]
    }
}

/// `picture` at another size, no larger than its own: each pixel is the middle of those it covers.
fn squeeze(picture: &gauge::Rgba, [width, height]: [u32; 2]) -> gauge::Rgba {
    // One line of pixels, `step` apart, to a shorter one; colours count as much as they are seen.
    fn line(from: &[[u8; 4]], first: usize, step: usize, n: usize, to: usize, seen: bool, mut put: impl FnMut(usize, [u8; 4])) {
        let k = n as f32 / to as f32;
        for i in 0..to {
            let (a, b) = (i as f32 * k, (i + 1) as f32 * k);
            let (mut sum, mut all, mut weight) = ([0.0f32; 4], 0.0f32, 0.0f32);
            for j in a as usize..(b.ceil() as usize).min(n) {
                let part = (b.min(j as f32 + 1.0) - a.max(j as f32)).max(0.0);
                let c = from[first + j * step].map(f32::from);
                let w = if seen { part * c[3] } else { part };
                for ch in 0..3 {
                    sum[ch] += c[ch] * w;
                }
                sum[3] += c[3] * part;
                (all, weight) = (all + part, weight + w);
            }
            let out = |sum: f32, by: f32| if by > 0.0 { (sum / by).round() as u8 } else { 0 };
            put(i, [out(sum[0], weight), out(sum[1], weight), out(sum[2], weight), out(sum[3], all)]);
        }
    }
    let (w, h) = (picture.width as usize, picture.height as usize);
    let (to_w, to_h) = ((width as usize).clamp(1, w), (height as usize).clamp(1, h));
    let both = |from: &[[u8; 4]], seen: bool| {
        let mut wide = from.to_vec();
        if to_w != w {
            wide = vec![[0; 4]; to_w * h];
            for y in 0..h {
                line(from, y * w, 1, w, to_w, seen, |x, c| wide[y * to_w + x] = c);
            }
        }
        if to_h == h {
            return wide;
        }
        let mut low = vec![[0; 4]; to_w * to_h];
        for x in 0..to_w {
            line(&wide, x, to_w, h, to_h, seen, |y, c| low[y * to_w + x] = c);
        }
        low
    };
    gauge::Rgba { width: to_w as u32, height: to_h as u32, pixels: both(&picture.pixels, true), glass: both(&picture.glass, false) }
}

/// The size of the window the picture is shown in (width and height in one word), 0 not known.
static WINDOW: AtomicU64 = AtomicU64::new(0);

/// Tells how large the window is that the next pictures are shown in.
pub(crate) fn set_window([width, height]: [u32; 2]) {
    WINDOW.store(u64::from(width) << 32 | u64::from(height), Ordering::Relaxed);
}

/// Where the game's picture is in a buffer of `width` x `height`. Windows stretches the buffer over the whole
/// window. For a window of another shape larp and the ports made from it make up for that: they draw the picture
/// narrower, or lower, with black beside it, where the gauge stood half outside the picture (2026-12-28). The
/// other ports let it be stretched.
fn area(width: u32, height: u32) -> Area {
    static FITS: OnceLock<bool> = OnceLock::new();
    let fits = *FITS.get_or_init(|| {
        crate::port::own().keeps_shape && crate::port::switch("STRETCH").is_none_or(|v| v != "1")
    });
    let window = if fits { WINDOW.load(Ordering::Relaxed) } else { 0 };
    area_in([width, height], [(window >> 32) as u32, window as u32])
}

/// As larp's `aspect_viewport_for`: shapes less than a hundredth apart are the same.
fn area_in([width, height]: [u32; 2], window: [u32; 2]) -> Area {
    let whole = Area { x: 0, y: 0, width, height };
    if width == 0 || height == 0 || window.contains(&0) {
        return whole;
    }
    let (w, h) = (width as f32, height as f32);
    let shape = window[0] as f32 / window[1] as f32 / (w / h);
    if (shape - 1.0).abs() < 0.01 {
        return whole;
    }
    let (inner_w, inner_h) = if shape < 1.0 { (w, h * shape) } else { (w / shape, h) };
    let [x, y] = [w - inner_w, h - inner_h].map(|rest| (rest / 2.0).round() as u32);
    Area { x, y, width: width - 2 * x, height: height - 2 * y }
}

/// How far up the speedometer standing at the line `y` can go on an output `height` tall, to stand
/// above what a race or a call shows ([`aside`]): only from the lower right corner, where that is.
fn lift_room(y: u32, (width, height): (u32, u32), l: Layout) -> u32 {
    if !l.in_corner((width, height)) {
        return 0;
    }
    let k = height as f32 / 1440.0;
    ((RACE_TALL * k).round() as u32).min(y.saturating_sub((EDGE_Y * k).round() as u32))
}

/// The map's palette the speedometer has: by day (1) or by night (0), on its way between them, and
/// when that was last asked.
static DAY: Mutex<(bool, f32, Option<Instant>)> = Mutex::new((false, 0.0, None));

/// Gives the speedometer the map's colours by day or by night.
pub fn set_gauge_day(day: bool) {
    held(&DAY).0 = day;
}

/// How much of the day's colours the speedometer has at `now`: it goes over to the others in half
/// a second, at once if it did not show.
fn day_now(now: Instant) -> f32 {
    let mut d = held(&DAY);
    let to = f32::from(u8::from(d.0));
    let passed = d.2.map_or(1.0, |at| now.saturating_duration_since(at).as_secs_f32());
    d.1 = if passed >= 0.5 { to } else if to > d.1 { (d.1 + 2.0 * passed).min(to) } else { (d.1 - 2.0 * passed).max(to) };
    d.2 = Some(now);
    d.1
}

/// How much of its glass the gauge does without (the low byte) and how much of all of it goes while the vehicle
/// is parked (the next), in percent; 0 for both: none.
pub fn set_gauge_look(word: u32) {
    SPEED_LOOK.store(word, Ordering::Relaxed);
}

/// How much of the gauge's glass is left out (0 to 1).
fn clear() -> f32 {
    (SPEED_LOOK.load(Ordering::Relaxed) & 0xFF).min(100) as f32 / 100.0
}

/// How much of the gauge is gone for a parked vehicle, and when that was last asked.
static RESTING: Mutex<(f32, Option<Instant>)> = Mutex::new((0.0, None));

/// From `at`, `passed` seconds later, on its way `to`: out of sight in a second, back in a sixth.
fn resting(at: f32, to: f32, passed: f32) -> f32 {
    if to > at { (at + passed).min(to) } else { (at - 6.0 * passed).max(to) }
}

/// How much of the gauge is gone for a parked vehicle at `now`: nothing while the menu is open, which is about
/// the gauge.
fn resting_now(now: Instant) -> f32 {
    let most = (SPEED_LOOK.load(Ordering::Relaxed) >> 8 & 0xFF).min(100) as f32 / 100.0;
    let to = if SPEED_PARKED.load(Ordering::Relaxed) && !menu_shown() { most } else { 0.0 };
    let mut r = held(&RESTING);
    let passed = r.1.map_or(0.0, |at| now.saturating_duration_since(at).as_secs_f32());
    // It did not show for a while: as it is to be, at once.
    r.0 = if passed > 0.5 { to } else { resting(r.0, to, passed) };
    r.1 = Some(now);
    r.0
}

/// Where and how big the mod's gauge and its menu are drawn: the trainer's layout word
/// (the place in the low byte: 0 lower right, 1 lower middle, 2 right middle, 3 lower left; the size
/// in percent in the next; 0 for both: the defaults). A new one draws both again at once, also while the
/// reading and the menu stand still.
pub fn set_gauge_layout(word: u32) {
    if SPEED_LAYOUT.swap(word, Ordering::Relaxed) == word {
        return;
    }
    if let Some((number, _)) = held(&SPEED).as_mut() {
        *number = next_number();
    }
    if let Some((number, _)) = held(&LIST).as_mut() {
        *number = next_number();
    }
    wake_gauge_drawer();
}

/// Where the player has put the gauge, for [`Spot::Own`]: the mod's word (from the left in the high half and from
/// the top in the low one, each in ten-thousandths of the room there is, and one; 0 nowhere). Before the
/// layout that has it there.
pub fn set_gauge_place(word: u32) {
    SPEED_PLACE.store(word, Ordering::Release);
}

/// While the player moves the gauge it shows whole, whatever the game shows there.
pub fn set_moving(moving: bool) {
    if !moving {
        FADES_THERE.store(false, Ordering::Relaxed);
    }
    MOVING.store(moving, Ordering::Release);
}

/// Whether it would fade where the player has moved it to.
pub fn fades_there() -> bool {
    FADES_THERE.load(Ordering::Relaxed)
}

/// Whether the gauge stands in the left half, where its strip and key panel keep to its left edge.
pub fn on_the_left() -> bool {
    match Layout::now().spot {
        Spot::LowerLeft | Spot::BesideMap => true,
        Spot::Own(x, _) => x < FULL / 2,
        _ => false,
    }
}

/// Where the gauge stands now, as a place of the player's own; `None` until it is drawn.
pub fn place_now() -> Option<(f32, f32)> {
    let out = out_size();
    let size = held(&SPEED_DRAWN).as_ref().map(|(_, _, p)| (p.width, p.height))?;
    Some(own_place(out, size, speed_at(out, size, Layout::now())))
}

/// `at` moved by so much of the output's height, as far as the gauge that shows stays on the screen.
pub fn place_moved(at: (f32, f32), by: (f32, f32)) -> (f32, f32) {
    let out = out_size();
    let Some(size) = held(&SPEED_DRAWN).as_ref().map(|(_, _, p)| (p.width, p.height)) else { return at };
    own_moved(out, size, at, by)
}

/// A place as the word [`set_gauge_place`] takes.
pub fn place_word((x, y): (f32, f32)) -> u32 {
    let part = |n: f32| (n.clamp(0.0, 1.0) * f32::from(FULL)).round() as u32 + 1;
    part(x) << 16 | part(y)
}

/// Where the game's minimap ends (the high half) and how wide the HUD it is in is, in ten-thousandths of that
/// HUD's height; and how the port draws it.
pub fn set_minimap(word: u32, moved: Moved) {
    MINIMAP.store(word, Ordering::Relaxed);
    MOVED.store(moved.word(), Ordering::Relaxed);
}

/// the mod's place on the screen (its Position row).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spot {
    LowerRight,
    LowerMiddle,
    RightMiddle,
    LowerLeft,
    BesideMap,
    /// Where the player has put it: how far from the left and from the top, each of [`FULL`].
    Own(u16, u16),
}

/// A place of the player's own at the right or the lower edge.
const FULL: u16 = 10_000;

/// the mod's place and size.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    spot: Spot,
    /// 1 the normal size; the trainer offers 0.8 to 1.5.
    size: f32,
    /// How the gauge is drawn (`gauge::Gauge::style`).
    style: u32,
    /// Room for the GPS route's strip above it (`gauge::route`).
    route: bool,
}

impl Layout {
    fn from_words(word: u32, own: u32) -> Layout {
        let part = |n: u32| n.checked_sub(1).filter(|n| *n <= u32::from(FULL)).map(|n| n as u16);
        let spot = match word & 0xFF {
            5 => part(own >> 16).zip(part(own & 0xFFFF)).map_or(Spot::LowerRight, |(x, y)| Spot::Own(x, y)),
            1 => Spot::LowerMiddle,
            2 => Spot::RightMiddle,
            3 => Spot::LowerLeft,
            4 => Spot::BesideMap,
            _ => Spot::LowerRight,
        };
        let percent = (word >> 8) & 0xFF;
        let size = if (50..=200).contains(&percent) { percent as f32 / 100.0 } else { 1.0 };
        Layout { spot, size, style: (word >> 16) & 0xFF, route: word >> 24 & 1 != 0 }
    }

    /// The gauge's column in this style at 1440p and the normal size: its width, and the tallest
    /// gauge with a two-row key panel and the gap above it (the menu sits on that line, so it stays
    /// put whatever the gauge below it is).
    fn column(self) -> (f32, f32) {
        let (wide, tall) = match self.style {
            gauge::DASHBOARD => (520.0, 420.0),
            gauge::WINDSHIELD => (560.0, 440.0),
            gauge::MINIMAL => (340.0, 350.0),
            // A car's, with the petrol and the engine under it (2026-12-28).
            _ => (340.0, 378.0),
        };
        (wide, if self.route { tall + gauge::route::ROOM } else { tall })
    }

    fn now() -> Layout {
        let word = SPEED_LAYOUT.load(Ordering::Acquire);
        Layout::from_words(word, SPEED_PLACE.load(Ordering::Acquire))
    }

    /// The gauge's column on an output of `width` x `height`: its left and right edge and the line it stands on.
    fn column_on(self, (width, height): (u32, u32)) -> [f32; 3] {
        let wide = (self.column().0 * self.drawn_scale(lines(width, height))).round() as u32;
        let x = column_x(width, wide, height, self);
        [x, x + wide as f32, gauge_bottom(width, height, self)]
    }

    /// Whether the gauge stands in the lower right corner, where it makes way for what the game shows there: also
    /// one that the player has moved only a little from it.
    fn in_corner(self, out: (u32, u32)) -> bool {
        self.spot == Spot::LowerRight || matches!(self.spot, Spot::Own(..)) && self.from_corner(out, NEAR, NEAR)
    }

    /// Whether any of the game's vehicle card or of what one can say would lie over it.
    fn near_corner(self, out: (u32, u32)) -> bool {
        self.spot == Spot::LowerRight || matches!(self.spot, Spot::Own(..)) && self.from_corner(out, CARD_W, CARD_H)
    }

    /// Whether its right edge and its lower one are no further than this (at 1440p) from where the corner has them.
    fn from_corner(self, (width, height): (u32, u32), x: f32, y: f32) -> bool {
        let k = height as f32 / 1440.0;
        let [_, right, bottom] = self.column_on((width, height));
        width as f32 - right <= (EDGE_X + x) * k && height as f32 - bottom <= (EDGE_Y + y) * k
    }

    /// The height the gauge and the menu are drawn for on an output `height` tall (they scale
    /// with it, `gauge.rs`).
    fn drawn_height(self, height: u32) -> u32 {
        ((height as f32 * self.size).round() as u32).max(1)
    }

    /// The scale `gauge.rs` then draws them at (to its 1440p sizes; never below a half).
    fn drawn_scale(self, height: u32) -> f32 {
        (self.drawn_height(height) as f32 / 1440.0).clamp(0.5, 3.0)
    }
}

/// Has the speedometer's thread (started the first time) draw the newest gauge at the output's
/// height.
fn wake_gauge_drawer() {
    let tx = GAUGE_DRAWER.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let spawned = std::thread::Builder::new().name("evail-gauge".into()).spawn(move || {
            let mut pace = Pace::default();
            let mut painter = gauge::Painter::default();
            while rx.recv().is_ok() {
                while rx.try_recv().is_ok() {}
                if let Some(took) = draw_newest_gauge(&mut painter) {
                    pace.drawn(took, Instant::now());
                    // What came meanwhile is drawn after this, the newest of it.
                    std::thread::sleep(rest(took));
                }
            }
        });
        match spawned {
            Ok(thread) => before_the_title(&thread),
            Err(e) => crate::log!("screen: no thread for the speedometer: {e}"),
        }
        tx
    });
    let _ = tx.send(());
}

/// Puts the gauge's thread before the title's many: it has less than a millisecond of work at a time, and
/// a title that keeps every core busy would leave the gauge standing. One step above the most the
/// title's threads get on a processor of 12 threads or fewer (`larp_hle`'s `placement`: above normal):
/// among equals it waits for its turn behind all of them (2026-12-20). Told from here, as it may not
/// get to run at all before that.
fn before_the_title(thread: &std::thread::JoinHandle<()>) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::{SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    // SAFETY: the thread's own handle, open as long as `thread` is.
    unsafe { SetThreadPriority(thread.as_raw_handle().cast(), THREAD_PRIORITY_HIGHEST) };
}

/// How long the gauge's thread rests after a picture that `took` so long: it never keeps more than a
/// third of one core busy, and a slow processor gets fewer pictures, but steady ones.
fn rest(took: Duration) -> Duration {
    (took * 2).min(Duration::from_millis(150))
}

/// How often the gauge is drawn, for the log: after the first ten seconds of it, then now and then.
#[derive(Default)]
struct Pace {
    since: Option<(Instant, u64)>,
    told: bool,
    pictures: u32,
    work: Duration,
    longest: Duration,
}

impl Pace {
    fn drawn(&mut self, took: Duration, now: Instant) {
        let given = SPEED_GIVEN.load(Ordering::Relaxed);
        let (from, before) = *self.since.get_or_insert((now, given));
        self.pictures += 1;
        self.work += took;
        self.longest = self.longest.max(took);
        let passed = now.duration_since(from);
        if passed < Duration::from_secs(if self.told { 300 } else { 10 }) {
            return;
        }
        let ms = |d: Duration| (d.as_secs_f32() * 10_000.0).round() / 10.0;
        crate::log!(
            "screen: the speedometer: {} pictures of {} readings in {} s, {} ms each, the longest {} ms, at {} lines",
            self.pictures,
            given - before,
            passed.as_secs(),
            ms(self.work / self.pictures),
            ms(self.longest),
            Layout::now().drawn_height(out_lines()),
        );
        *self = Pace { told: true, ..Pace::default() };
    }
}

/// The lines the gauge is drawn for on the output it was last on (0 none yet).
fn out_lines() -> u32 {
    lines(SPEED_OUT_W.load(Ordering::Relaxed), SPEED_OUT_H.load(Ordering::Relaxed))
}

/// Draws the newest gauge, unless it is drawn already at this height, and says how long that took.
/// It is kept also when there are newer numbers by then: they come faster than a busy processor
/// draws, and waiting for a picture nothing came after left the gauge standing for seconds
/// (2026-12-19). Not when the gauge was hidden meanwhile, or its size is another now.
fn draw_newest_gauge(painter: &mut gauge::Painter) -> Option<Duration> {
    let out_h = out_lines();
    if out_h == 0 {
        return None;
    }
    let hidden = SPEED_HIDDEN.load(Ordering::Acquire);
    let (number, g) = held(&SPEED).clone()?;
    let drawn_h = Layout::now().drawn_height(out_h);
    if held(&SPEED_DRAWN).as_ref().is_some_and(|(n, h, _)| *n == number && *h == drawn_h) {
        return None;
    }
    let begun = Instant::now();
    let picture = painter.draw(&g, drawn_h)?;
    let took = begun.elapsed();
    let mut drawn = held(&SPEED_DRAWN);
    let same_size = Layout::now().drawn_height(out_lines()) == drawn_h;
    if SPEED_HIDDEN.load(Ordering::Acquire) == hidden && same_size {
        *drawn = Some((number, drawn_h, picture));
    }
    Some(took)
}

/// The gauge's distance from the edges, as the minimap's from the lower left (at 1440p).
const EDGE_X: f32 = 42.7;
const EDGE_Y: f32 = 37.3;
/// Where the large minimap ends (at 1440p; its normal size ends at 446), for as long as the mod in the game has
/// not measured it, and the room beside it for what the map shows on its edge.
const MAP_ENDS: f32 = 598.0;
const MAP_GAP: f32 = 28.0;
/// How near the screen's edge the player may put it (at 1440p).
const OWN_EDGE: f32 = 8.0;
/// So near the lower right corner a place of the player's own is as good as it (at 1440p).
const NEAR: f32 = 48.0;
/// The room the game's vehicle card and the choices of what to say take there (at 1440p).
const CARD_W: f32 = 400.0;
const CARD_H: f32 = 330.0;
/// What a race shows in the corner, from the gauge's bottom line up, with room to spare (at 1440p;
/// the lap, the place and the time are 254 tall).
const RACE_TALL: f32 = 300.0;
/// Between the menu and the gauge when the menu goes beside it (at 1440p).
const MENU_GAP: f32 = 16.0;

/// The lines the gauge and the menu are drawn for on an output `width` x `height`: its height, or on a screen
/// that stands on its side its width (by the height the menu lay over the gauge there, 2026-12-28).
fn lines(width: u32, height: u32) -> u32 {
    height.min(width)
}

/// The line the bottom of the gauge sits on, on an output `width` x `height`.
fn gauge_bottom(width: u32, height: u32, l: Layout) -> f32 {
    let k = height as f32 / 1440.0;
    match l.spot {
        Spot::RightMiddle => ((height as f32 + l.column().1 * l.drawn_scale(lines(width, height))) / 2.0).round(),
        Spot::LowerRight | Spot::LowerMiddle | Spot::LowerLeft | Spot::BesideMap => height as f32 - (EDGE_Y * k).round(),
        Spot::Own(_, y) => {
            let edge = own_edge(height);
            (edge + (height as f32 - 2.0 * edge) * f32::from(y) / f32::from(FULL)).round()
        }
    }
}

/// The edge that a place of the player's own keeps to.
fn own_edge(height: u32) -> f32 {
    (OWN_EDGE * height as f32 / 1440.0).round()
}

/// The place of the player's own that has a gauge of `size` stand at `at`.
fn own_place((width, height): (u32, u32), (w, h): (u32, u32), at: (u32, u32)) -> (f32, f32) {
    let edge = own_edge(height);
    let [room, tall] = own_room((width, height), w);
    (((at.0 as f32 - edge) / room).clamp(0.0, 1.0), (((at.1 + h) as f32 - edge) / tall).clamp(0.0, 1.0))
}

/// The room for one `w` wide: from side to side, and for its lower edge from the top down.
fn own_room((width, height): (u32, u32), w: u32) -> [f32; 2] {
    let edge = own_edge(height);
    [(width as f32 - 2.0 * edge - w as f32).max(1.0), (height as f32 - 2.0 * edge).max(1.0)]
}

/// `at` moved `by` so much of the output's height, a gauge of `size` staying whole on the screen.
fn own_moved(out: (u32, u32), (w, h): (u32, u32), at: (f32, f32), by: (f32, f32)) -> (f32, f32) {
    let [room, tall] = own_room(out, w);
    let [x, y] = [by.0 * out.1 as f32 / room, by.1 * out.1 as f32 / tall];
    ((at.0 + x).clamp(0.0, 1.0), (at.1 + y).clamp((h as f32 / tall).min(1.0), 1.0))
}

/// Where the gauge begins beside the minimap on an output `width` x `height`. The HUD fills the output, or as
/// much of its middle as its shape allows (larp-more-better keeps it 16:9 on a wide screen, where it can
/// draw the minimap elsewhere: `moved`).
fn beside_map(width: u32, height: u32, minimap: u32, moved: Moved) -> f32 {
    let (w, h) = (width as f32, height as f32);
    let gap = MAP_GAP * h / 1440.0;
    let [ends, wide] = [minimap >> 16, minimap & 0xFFFF].map(|n| n as f32 / 10_000.0);
    if !(ends > 0.0 && wide > ends) {
        return (MAP_ENDS * h / 1440.0 + gap).round();
    }
    let tall = h.min(w / wide);
    let beside = (w - wide * tall) / 2.0;
    let own = ends * tall + gap;
    // On a screen of the HUD's own shape the port leaves the minimap where it is; a native renderer does so only
    // where the game draws its interface into the picture itself.
    let moves = beside >= 1.0 || moved.always && (width, height) != (3840, 2160);
    let Moved { edge, scale, .. } = if moves { moved } else { Moved::NOT };
    let drawn = if edge { 0.0 } else { beside } + own * scale;
    // Never left of where the game has it: larp-more-better (0.9.1) leaves the minimap's blurred back there,
    // over whatever is behind it.
    drawn.max(beside + own).round()
}

/// The left edge of a picture `w` wide in the gauge's column.
fn column_x(width: u32, w: u32, height: u32, l: Layout) -> f32 {
    let k = height as f32 / 1440.0;
    match l.spot {
        Spot::LowerMiddle => (width as f32 - w as f32) / 2.0,
        Spot::LowerRight | Spot::RightMiddle => width as f32 - w as f32 - (EDGE_X * k).round(),
        Spot::LowerLeft => (EDGE_X * k).round(),
        Spot::BesideMap => beside_map(width, height, MINIMAP.load(Ordering::Relaxed), Moved::of(MOVED.load(Ordering::Relaxed))).min(width as f32 - w as f32),
        Spot::Own(x, _) => {
            let room = width as f32 - 2.0 * own_edge(height) - w as f32;
            (own_edge(height) + room.max(0.0) * f32::from(x) / f32::from(FULL)).round()
        }
    }
}

/// Where the speedometer of `size` goes on an output `width` x `height`: by default the lower
/// right corner, as far from the edges as the minimap is from the lower left (43 and 37 pixels at
/// 1440p).
fn speed_at((width, height): (u32, u32), (w, h): (u32, u32), l: Layout) -> (u32, u32) {
    let x = column_x(width, w, height, l);
    // One that the player has put at the top and that grew since (the route's strip) goes down.
    let top = if matches!(l.spot, Spot::Own(..)) { own_edge(height).min(height as f32 - h as f32) } else { 0.0 };
    let y = gauge_bottom(width, height, l) - h as f32;
    (x.max(0.0).round() as u32, y.max(top).max(0.0).round() as u32)
}

/// Where the mod's small menu of `size` goes: in the gauge's column, its bottom just
/// above the tallest gauge (1022 of 1440 lines at the normal size in the corner), or above the one there is
/// (`gauge_h` high) should its key panel have more than two rows, as with long names of keys. Where that
/// leaves no room (the gauge at the side's middle, or large), beside the gauge on its left (on its right
/// from the lower left corner). Where the player has put the gauge high up, under it.
fn gauge_menu_at((width, height): (u32, u32), (w, h): (u32, u32), gauge_h: u32, l: Layout) -> (u32, u32) {
    let (k, s) = (height as f32 / 1440.0, l.drawn_scale(lines(width, height)));
    let own = matches!(l.spot, Spot::Own(..));
    let on_it = |x: f32| x.min(width as f32 - w as f32).max(0.0).round() as u32;
    let edge = if own { own_edge(height) } else { (EDGE_Y * k).round() };
    let bottom = gauge_bottom(width, height, l).max(if own { edge + gauge_h as f32 } else { 0.0 });
    let (wide, tall) = l.column();
    let gauge_h = if gauge_h == 0 { 0.0 } else { gauge_h as f32 + 6.0 * s };
    let top = (bottom - (tall * s).max(gauge_h)).round() - h as f32;
    if top >= edge {
        return (on_it(column_x(width, w, height, l)), top as u32);
    }
    let under = (bottom + MENU_GAP * k).round();
    if own && under + h as f32 <= height as f32 - edge {
        return (on_it(column_x(width, w, height, l)), under as u32);
    }
    let column = column_x(width, (wide * s).round() as u32, height, l);
    let (left, right) = (column - MENU_GAP * k - w as f32, column + (wide * s).round() + MENU_GAP * k);
    // Beside the map on a narrow screen there is no room on the right of a large gauge: over the map then.
    let to_the_right = match l.spot {
        Spot::LowerLeft | Spot::BesideMap => right + w as f32 <= width as f32 || left < 0.0,
        Spot::Own(x, _) => x < FULL / 2,
        _ => false,
    };
    let x = if to_the_right { right } else { left };
    let y = (bottom - h as f32).max(edge);
    (on_it(x), y.round() as u32)
}

/// A picture in an upload buffer: its rows, and its glass's behind them.
struct Prepared {
    buffer: ID3D12Resource,
    pitch: u32,
    size: [u32; 2],
}

/// What was last drawn for an output: its size and format, the number of what is in the buffer.
struct Own {
    output: ([u32; 2], DXGI_FORMAT),
    /// The part of the output the game's picture was in.
    area: Area,
    number: u64,
    /// As it was painted, and what is in the buffer: smaller where the game's picture is.
    painted: [u32; 2],
    picture: Option<Prepared>,
}

/// The menu's and the gauge's.
static OWN: [Mutex<Option<Own>>; 2] = [const { Mutex::new(None) }; 2];
const MENU: usize = 0;
const GAUGE: usize = 1;

/// `picture`, painted for the whole of `out`, in a buffer as it goes in the part `a` of it.
fn prepare(host: &Host, picture: &gauge::Rgba, out: [u32; 2], a: Area) -> Option<Prepared> {
    let own = [picture.width, picture.height];
    let to = a.squeezed(out, own);
    let small;
    let picture = if to == own || picture.pixels.len() != picture.glass.len() || picture.pixels.len() != (own[0] * own[1]) as usize {
        picture
    } else {
        small = squeeze(picture, to);
        &small
    };
    let pitch = u64::from(picture.width) * 4;
    let rows = (pitch * u64::from(picture.height)) as usize;
    if picture.pixels.len() * 4 != rows || picture.glass.len() * 4 != rows {
        return None;
    }
    let (buffer, data) = host.upload_buffer(2 * rows as u64)?;
    // SAFETY: the new mapped buffer holds the picture's rows, `pitch` bytes each, and as many of
    // its glass behind them; nothing reads it yet.
    unsafe {
        std::ptr::copy_nonoverlapping(picture.pixels.as_ptr().cast::<u8>(), data, rows);
        std::ptr::copy_nonoverlapping(picture.glass.as_ptr().cast::<u8>(), data.add(rows), rows);
    }
    Some(Prepared { buffer, pitch: pitch as u32, size: [picture.width, picture.height] })
}

/// Records the menu, and with `gauge_too` the gauge, into `back` (a copy destination of `width` x
/// `height` pixels, left so): the gauge stepped aside for what the game shows ([`aside`]). The
/// buffers drawn from, which the caller keeps until the list has run.
pub(crate) fn record(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    format: DXGI_FORMAT,
    width: u32,
    height: u32,
    gauge_too: bool,
) -> Vec<ID3D12Resource> {
    let out = ([width, height], format);
    let gauge = (gauge_too && gauge_shown()).then(|| record_gauge(host, list, back, out, step_aside(width, height))).flatten();
    let menu = menu_shown().then(|| record_menu(host, list, back, out)).flatten();
    gauge.into_iter().chain(menu).collect()
}

/// Records the gauge alone into `back` right after vodka put the picture there and before it draws
/// the game's interface over it (`present::copy_resource`). As [`record`] otherwise.
pub(crate) fn record_gauge_under(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    format: DXGI_FORMAT,
    width: u32,
    height: u32,
) -> Option<ID3D12Resource> {
    record_gauge(host, list, back, ([width, height], format), step_aside(width, height))
}

/// How the gauge makes way in this picture, on a buffer of `width` x `height`.
fn step_aside(width: u32, height: u32) -> aside::Way {
    let a = area(width, height);
    let way = aside::step(Instant::now(), height, (a.y as f32 + gauge_bottom(width, height, Layout::now()) * a.low(height)) / height as f32);
    if MOVING.load(Ordering::Acquire) {
        // One has to see what one moves.
        FADES_THERE.store(way.fade > 0.5, Ordering::Relaxed);
        return aside::Way::default();
    }
    way
}

/// What is kept for `output` in `slot`, empty for another one than the last.
fn kept(slot: &mut Option<Own>, output: ([u32; 2], DXGI_FORMAT), area: Area) -> &mut Own {
    if slot.as_ref().is_some_and(|o| o.output != output || o.area != area) {
        *slot = None;
    }
    slot.get_or_insert(Own { output, area, number: 0, painted: [0; 2], picture: None })
}

fn record_menu(host: &Host, list: &ID3D12GraphicsCommandList, back: &ID3D12Resource, output: ([u32; 2], DXGI_FORMAT)) -> Option<ID3D12Resource> {
    let ([width, height], format) = output;
    let a = area(width, height);
    let mut slot = held(&OWN[MENU]);
    let own = kept(&mut slot, output, a);
    let fresh = held(&LIST).as_ref().filter(|(n, _)| *n != own.number).cloned();
    if let Some((number, menu)) = fresh
        && let Some(picture) = gauge::render_menu(&menu, Layout::now().drawn_height(lines(width, height)))
    {
        own.picture = Some(prepare(host, &picture, [width, height], a)?);
        own.painted = [picture.width, picture.height];
        own.number = number;
    }
    let picture = own.picture.as_ref()?;
    let gauge_h = if gauge_shown() { held(&SPEED_DRAWN).as_ref().map_or(0, |(_, _, p)| p.height) } else { 0 };
    let at = gauge_menu_at((width, height), own.painted.into(), gauge_h, Layout::now());
    put(host, list, back, format, [width, height], picture, a.at([width, height], at), aside::Way::default(), MENU)
}

fn record_gauge(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    output: ([u32; 2], DXGI_FORMAT),
    way: aside::Way,
) -> Option<ID3D12Resource> {
    let ([width, height], format) = output;
    let a = area(width, height);
    let mut slot = held(&OWN[GAUGE]);
    let own = kept(&mut slot, output, a);
    // Drawn on its own thread whenever the reading changes: some milliseconds the present does not
    // wait for.
    let (was_wide, was_tall) = (SPEED_OUT_W.swap(width, Ordering::Relaxed), SPEED_OUT_H.swap(height, Ordering::Relaxed));
    if [was_wide, was_tall] != [width, height] {
        wake_gauge_drawer();
    }
    let (number, drawn_h, picture) = held(&SPEED_DRAWN).clone()?;
    if number != own.number {
        if drawn_h != Layout::now().drawn_height(lines(width, height)) {
            return None;
        }
        own.picture = Some(prepare(host, &picture, [width, height], a)?);
        own.painted = [picture.width, picture.height];
        own.number = number;
    }
    let picture = own.picture.as_ref()?;
    if way.gone() {
        return None;
    }
    let (x, y) = speed_at((width, height), own.painted.into(), Layout::now());
    // Above what a race or a call shows (from the lower right corner only, and only as high as there
    // is room), unless the small menu stands there.
    let lift = if way.lift > 0.0 && !menu_shown() { ((way.lift * height as f32 / a.low(height)).round() as u32).min(lift_room(y, (width, height), Layout::now())) } else { 0 };
    put(host, list, back, format, [width, height], picture, a.at([width, height], (x, y.saturating_sub(lift))), way, GAUGE)
}

#[allow(clippy::too_many_arguments)]
fn put(
    host: &Host,
    list: &ID3D12GraphicsCommandList,
    back: &ID3D12Resource,
    format: DXGI_FORMAT,
    out: [u32; 2],
    picture: &Prepared,
    at: (u32, u32),
    way: aside::Way,
    slot: usize,
) -> Option<ID3D12Resource> {
    if picture.size[0] > out[0] || picture.size[1] > out[1] {
        return None;
    }
    let painted = glass::Painted { buffer: &picture.buffer, pitch: picture.pitch, size: picture.size };
    let now = Instant::now();
    let day = day_now(now);
    // Without most of its glass the gauge is light at every hour, as the Windshield style is: the day's dark ink
    // needs the day's light glass.
    let (day, clear, parked) = if slot == GAUGE { (if clear() > 0.5 { 0.0 } else { day }, clear(), resting_now(now)) } else { (day, 0.0, 0.0) };
    if parked >= 1.0 {
        return None;
    }
    let how = glass::Drawn { fade: way.fade, all: way.all, day, clear, parked };
    glass::draw(host, list, back, format, out, &painted, at.into(), how, slot).then(|| picture.buffer.clone())
}

/// One test at a time shows a gauge.
#[cfg(test)]
pub(crate) static ONE_GAUGE: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use gauge::{Gauge, Hint, ENGINE_ON};
    use crate::draw::{ListKind, ListRow};

    const SCREENS: [(u32, u32); 24] = [
        (1280, 720), (1920, 1080), (1920, 1200), (2560, 1080), (2560, 1440), (3440, 1440), (3840, 1600), (3840, 2160), (5120, 1440),
        // Small and old ones, the handhelds (1280x800), 16:10, 4:3 and 5:4, a second screen on its side, 32:9 and 8K.
        (800, 600), (1024, 768), (1280, 800), (1280, 1024), (1366, 768), (1600, 900), (1600, 1200), (1080, 1920), (1440, 2560), (2560, 1600),
        (2880, 1800), (3840, 1080), (3840, 2400), (5120, 2160), (7680, 4320),
    ];
    const SPOTS: [Spot; 5] = [Spot::LowerRight, Spot::LowerMiddle, Spot::RightMiddle, Spot::LowerLeft, Spot::BesideMap];
    const SIZES: [f32; 4] = [0.8, 1.0, 1.25, 1.5];
    /// Places of the player's own: the corners, the middle, the edges, and some between.
    const OWN: [Spot; 13] = [
        Spot::Own(0, 0), Spot::Own(FULL, 0), Spot::Own(0, FULL), Spot::Own(FULL, FULL), Spot::Own(5_000, 5_000), Spot::Own(5_000, 0), Spot::Own(5_000, FULL),
        Spot::Own(0, 5_000), Spot::Own(FULL, 5_000), Spot::Own(4_999, 6_500), Spot::Own(2_500, 3_000), Spot::Own(7_500, 8_000), Spot::Own(9_000, 4_200),
    ];

    /// The tallest gauge: a car with the revs strip, the meters and a two-row key panel.
    fn tallest() -> Gauge {
        let hint = |k: &str, icon: &str| Hint { keys: vec![k.into()], icon: icon.into(), on: Some(false), label: icon.into() };
        Gauge {
            kind: 2, kmh: 187, top_kmh: 296, height_m: None, altitude_m: 4, climb_dm: 0, heading: 245, gear: Some(5), rpm: Some(5400), redline: 7200,
            flags: ENGINE_ON, name: "Banshee".into(), fuel: Some(75), engine: Some(100),
            keys: vec![hint("H", "lights"), hint("1", "highbeam"), hint("2", "hazard"), hint("3", "windows"), hint("4", "trunk"), hint("5", "hood"), hint("6", "lock"), hint("7", "engine")],
            ..Gauge::default()
        }
    }

    fn menu() -> ListMenu {
        let row = |label: &str| ListRow { label: label.into(), detail: String::new(), kind: ListKind::Action, key: String::new(), icon: String::new() };
        let labels = ["Speedometer", "Key panel", "Units", "Position", "Size", "High beams", "Hazard lights", "Windows", "Trunk", "Hood", "Lock doors", "Engine"];
        ListMenu {
            title: "Speedometer".into(),
            rows: labels.iter().map(|l| row(l)).collect(),
            highlighted: Some(0),
            total: labels.len(),
            description: "Where the speedometer and this menu sit on the screen.".into(),
            keys: vec![("Enter".into(), "select".into()), ("Tab".into(), "set key".into()), ("F4".into(), "close".into())],
            ..ListMenu::default()
        }
    }

    /// New numbers all the time, faster than they can be drawn: the gauge keeps up all the same, and
    /// what it shows once it is hidden is nothing (2026-12-19: it stood still for seconds).
    #[test]
    fn the_gauge_moves_while_the_numbers_do() {
        let _one = held(&ONE_GAUGE);
        SPEED_OUT_W.store(3840, Ordering::Relaxed);
        SPEED_OUT_H.store(2160, Ordering::Relaxed);
        let from = Instant::now();
        let (mut kmh, mut seen, mut last) = (0, Vec::new(), from);
        while from.elapsed() < Duration::from_secs(3) {
            kmh = (kmh + 1) % 290;
            show_gauge(Gauge { kmh, rpm: Some(1000 + kmh * 20), ..tallest() });
            std::thread::sleep(Duration::from_micros(500));
            let number = held(&SPEED_DRAWN).as_ref().map(|d| d.0);
            if number.is_some() && seen.last() != Some(&number) {
                seen.push(number);
                last = Instant::now();
            }
        }
        println!("{} pictures of {kmh}+ readings in 3 s", seen.len());
        assert!(seen.len() >= 6, "only {} pictures in 3 s", seen.len());
        assert!(last.elapsed() < Duration::from_millis(1000), "it stopped");
        hide_speed();
        std::thread::sleep(Duration::from_millis(400));
        assert!(held(&SPEED_DRAWN).is_none(), "an old picture after it was hidden");
        SPEED_OUT_H.store(0, Ordering::Relaxed);
    }

    /// What one picture costs, the standard gauge with its keys (with --nocapture): the first, and
    /// those after it.
    #[test]
    fn what_a_picture_costs() {
        for height in [1080, 1440, 2160] {
            let g = |kmh| Gauge { kmh, rpm: Some(1000 + 30 * kmh), ..tallest() };
            let mut painter = gauge::Painter::default();
            let from = Instant::now();
            assert!(painter.draw(&g(60), height).is_some());
            let first = from.elapsed();
            let from = Instant::now();
            for kmh in 61..161 {
                assert!(painter.draw(&g(kmh), height).is_some());
            }
            println!("{height} lines: the first {:.1} ms, then {:.2} ms a picture", first.as_secs_f32() * 1000.0, from.elapsed().as_secs_f32() * 10.0);
        }
    }

    #[test]
    fn the_gauges_thread_rests_twice_as_long_as_it_works() {
        assert_eq!(rest(Duration::from_millis(4)), Duration::from_millis(8));
        assert_eq!(rest(Duration::from_secs(1)), Duration::from_millis(150));
    }

    #[test]
    fn a_parked_gauge_goes_slowly_and_is_back_at_once() {
        let frame = 1.0 / 60.0;
        let after = |from: f32, to: f32, frames: u32| (0..frames).fold(from, |at, _| resting(at, to, frame));
        assert!((after(0.0, 1.0, 30) - 0.5).abs() < 0.01, "half gone in half a second");
        assert_eq!(after(0.0, 0.65, 60), 0.65, "dimmed, and no more");
        assert_eq!(after(1.0, 0.0, 11), 0.0, "back in a sixth of one");
        assert_eq!(resting(0.3, 0.3, 1.0), 0.3);
    }

    #[test]
    fn the_layout_word_reads_back() {
        assert_eq!(Layout::from_words(0, 0), Layout { spot: Spot::LowerRight, size: 1.0, style: 0, route: false });
        assert_eq!(Layout::from_words(1 | 125 << 8, 0), Layout { spot: Spot::LowerMiddle, size: 1.25, style: 0, route: false });
        assert_eq!(Layout::from_words(2 | 80 << 8, 0), Layout { spot: Spot::RightMiddle, size: 0.8, style: 0, route: false });
        // Unknown places and sizes out of range: the defaults.
        assert_eq!(Layout::from_words(9 | 250 << 8, 0), Layout { spot: Spot::LowerRight, size: 1.0, style: 0, route: false });
        assert_eq!(Layout::from_words(150 << 8, 0).drawn_height(1080), 1620);
        assert_eq!(Layout::from_words(1 << 24 | 2 << 16 | 100 << 8 | 1, 0), Layout { spot: Spot::LowerMiddle, size: 1.0, style: gauge::DASHBOARD, route: true });
        assert_eq!(Layout::from_words(100 << 8 | 3, 0), Layout { spot: Spot::LowerLeft, size: 1.0, style: 0, route: false });
        assert_eq!(Layout::from_words(100 << 8 | 4, 0), Layout { spot: Spot::BesideMap, size: 1.0, style: 0, route: false });
    }

    #[test]
    fn a_place_of_ones_own_reads_back() {
        let word = |x, y| Layout::from_words(100 << 8 | 5, place_word((x, y))).spot;
        assert_eq!((word(0.0, 0.0), word(1.0, 1.0)), (Spot::Own(0, 0), Spot::Own(FULL, FULL)));
        assert_eq!((word(0.12345, 0.5), word(-3.0, 9.0)), (Spot::Own(1235, 5000), Spot::Own(0, FULL)));
        // None kept, or nonsense: the lower right corner.
        for own in [0, 1, 1 << 16, u32::MAX] {
            assert_eq!(Layout::from_words(100 << 8 | 5, own).spot, Spot::LowerRight, "{own:#x}");
        }
        assert_eq!(Layout::from_words(100 << 8 | 1, place_word((0.5, 0.5))).spot, Spot::LowerMiddle, "kept, but not picked");
    }

    /// Taken as a place of the player's own, the gauge stands where it stood: moving begins without a jump. And it
    /// stays by its edge in another size, style or resolution.
    #[test]
    fn moving_begins_where_the_gauge_stands() {
        for out in SCREENS {
            for spot in SPOTS {
                for (w, h) in [(340, 378), (520, 420), (560, 200), (90, 60)] {
                    let l = Layout { spot, size: 1.0, style: 0, route: false };
                    let k = l.drawn_scale(lines(out.0, out.1));
                    let size = ((w as f32 * k) as u32, (h as f32 * k) as u32);
                    let was = speed_at(out, size, l);
                    let own = Layout::from_words(100 << 8 | 5, place_word(own_place(out, size, was)));
                    let is = speed_at(out, size, own);
                    // The corners' own distance from the edges is kept; one beyond the screen comes in.
                    let near = |a: u32, b: u32| a.abs_diff(b) <= 1 + out.0 / 10_000;
                    let edge = own_edge(out.1) as u32;
                    assert!(near(is.0, was.0.min(out.0 - size.0 - edge)) && near(is.1, was.1.max(edge)), "{out:?} {spot:?} {size:?}: {was:?} {is:?}");
                }
            }
        }
        // Flush right in one style is flush right in a wider one, on another screen too.
        let right = |out: (u32, u32), w: u32| speed_at(out, (w, 300), Layout { spot: Spot::Own(FULL, 5_000), size: 1.0, style: 0, route: false }).0 + w;
        assert_eq!((right((2560, 1440), 340), right((2560, 1440), 520), right((3840, 2160), 780)), (2552, 2552, 3828));
    }

    #[test]
    fn it_never_leaves_the_screen() {
        for out in SCREENS {
            for size in [(170, 100), (560, 420), (780, 590)] {
                let mut at = (0.5, 0.5);
                for by in [(9.0, 9.0), (-9.0, 0.0), (0.0, -9.0), (9.0, 0.0), (0.001, 0.001), (0.0, 0.3), (-0.4, -0.2)] {
                    at = own_moved(out, size, at, by);
                    let spot = Layout::from_words(5, place_word(at)).spot;
                    let (x, y) = speed_at(out, size, Layout { spot, size: 1.0, style: 0, route: false });
                    assert!(x + size.0 <= out.0 && y + size.1 <= out.1, "{out:?} {size:?} {at:?}: {x},{y}");
                }
            }
        }
        // As far as it is told: a tenth of the height to the right and down.
        let l = |at| Layout { spot: Layout::from_words(5, place_word(at)).spot, size: 1.0, style: 0, route: false };
        let (out, size) = ((2560, 1440), (340, 378));
        let from = (0.3, 0.5);
        let (a, b) = (speed_at(out, size, l(from)), speed_at(out, size, l(own_moved(out, size, from, (0.1, 0.1)))));
        assert!((b.0 - a.0).abs_diff(144) <= 1 && (b.1 - a.1).abs_diff(144) <= 1, "{a:?} {b:?}");
        // From the top it goes down at once: nothing of the way was kept above the screen.
        let top = own_moved(out, size, (0.5, 0.0), (0.0, 0.0));
        assert_eq!(speed_at(out, size, l(top)).1, 8);
        assert_eq!(speed_at(out, size, l(own_moved(out, size, top, (0.0, 0.05)))).1, 80);
    }

    /// Moved only a little from the lower right corner it makes way there as before; elsewhere it stays.
    #[test]
    fn a_place_near_the_corner_is_as_good_as_it() {
        for out in [(1920, 1080), (2560, 1440), (3440, 1440), (3840, 2160)] {
            let k = out.1 as f32 / 1440.0;
            for style in 0..=gauge::WINDSHIELD {
                let corner = Layout { spot: Spot::LowerRight, size: 1.0, style, route: false };
                let size = ((corner.column().0 * k) as u32, (300.0 * k) as u32);
                let from = own_place(out, size, speed_at(out, size, corner));
                let moved = |x: f32, y: f32| Layout { spot: Layout::from_words(5, place_word(own_moved(out, size, from, (x / 1440.0, y / 1440.0)))).spot, ..corner };
                let is = |l: Layout| (l.in_corner(out), l.near_corner(out), lift_room(speed_at(out, size, l).1, out, l) > 0);
                assert_eq!(is(corner), (true, true, true));
                assert_eq!(is(moved(0.0, 0.0)), (true, true, true), "{out:?} style {style}");
                assert_eq!(is(moved(-40.0, -40.0)), (true, true, true));
                assert_eq!(is(moved(-200.0, 0.0)), (false, true, false), "the card would lie over it");
                assert_eq!(is(moved(0.0, -200.0)), (false, true, false));
                assert_eq!(is(moved(-600.0, 0.0)), (false, false, false));
                assert_eq!(is(moved(0.0, -400.0)), (false, false, false));
            }
        }
        for spot in [Spot::LowerMiddle, Spot::RightMiddle, Spot::LowerLeft, Spot::BesideMap] {
            let l = Layout { spot, size: 1.5, style: 2, route: true };
            assert_eq!((l.in_corner((1920, 1080)), l.near_corner((1920, 1080))), (false, false), "{spot:?} as before");
        }
    }

    #[test]
    fn the_default_layout_is_the_old_corner() {
        let l = Layout::from_words(0, 0);
        for (width, height) in SCREENS.into_iter().filter(|(w, h)| w > h) {
            let small = Gauge { keys: Vec::new(), rpm: None, ..tallest() };
            let pictures = [gauge::render(&tallest(), height), gauge::render(&small, height), gauge::render_menu(&menu(), height)];
            for p in pictures.into_iter().map(|p| p.expect("drawn")) {
                let (w, h) = (p.width, p.height);
                let k = height as f32 / 1440.0;
                let (mx, my) = ((42.7 * k).round() as u32, (37.3 * k).round() as u32);
                assert_eq!(speed_at((width, height), (w, h), l), (width - w - mx, height - h - my), "{width}x{height}");
                // Never drawn smaller than for 720 lines.
                let bottom = ((height - my) as f32 - 378.0 * k.max(0.5)).round() as u32;
                assert_eq!(gauge_menu_at((width, height), (w, h), 0, l), (width - w - mx, bottom - h), "{width}x{height}");
            }
        }
    }

    /// larp's window, dragged or maximised to another shape than its picture.
    #[test]
    fn the_picture_in_a_window_of_another_shape() {
        let at = |buffer, window| {
            let Area { x, y, width, height } = area_in(buffer, window);
            assert!(x + width <= buffer[0] && y + height <= buffer[1]);
            [x, y, width, height]
        };
        assert_eq!(at([2560, 1440], [2560, 1440]), [0, 0, 2560, 1440]);
        assert_eq!(at([2560, 1440], [1280, 721]), [0, 0, 2560, 1440], "hardly another");
        assert_eq!(at([2560, 1440], [0, 0]), [0, 0, 2560, 1440], "not known, or minimised");
        assert_eq!(at([1920, 1080], [1920, 1001]), [70, 0, 1780, 1080], "maximised under a title bar");
        assert_eq!(at([2560, 1440], [3440, 1361]), [380, 0, 1800, 1440], "on a wide screen");
        assert_eq!(at([1280, 720], [1280, 800]), [0, 36, 1280, 648]);
        assert_eq!(at([0, 0], [1280, 800]), [0, 0, 0, 0]);
    }

    /// On the screen, after Windows has stretched the buffer over the window, the gauge has the shape it is
    /// painted in, at the same place in the game's picture (it was drawn out, 2026-12-29).
    #[test]
    fn the_gauge_keeps_its_shape_in_a_window_of_another_shape() {
        for out in [[2560u32, 1440u32], [1920, 1080], [3440, 1440]] {
            for window in [out, [3440, 1440], [2560, 1072], [800, 1400], [1920, 1001], [5120, 1440]] {
                let a = area_in(out, window);
                let own = [out[0] / 8, out[1] / 4];
                let at = speed_at((out[0], out[1]), (own[0], own[1]), Layout::from_words(0, 0));
                let ((x, y), [w, h]) = (a.at(out, at), a.squeezed(out, own));
                assert!(x >= a.x && y >= a.y && x + w <= a.x + a.width && y + h <= a.y + a.height, "{out:?} in {window:?}: {x},{y} {w}x{h} in {a:?}");
                let shown = [w as f32 * window[0] as f32 / out[0] as f32, h as f32 * window[1] as f32 / out[1] as f32];
                let (is, was) = (shown[0] / shown[1], own[0] as f32 / own[1] as f32);
                assert!((is / was - 1.0).abs() < 0.02, "{out:?} in {window:?}: {is} for {was}");
                if window == out {
                    assert_eq!(((x, y), [w, h]), (at, own), "as it was where nothing is pressed together");
                }
            }
        }
    }

    #[test]
    fn a_picture_pressed_together_keeps_its_colours() {
        let of = |f: &dyn Fn(u32, u32) -> [u8; 4]| (0..6).flat_map(|y| (0..8).map(move |x| (x, y))).map(|(x, y)| f(x, y)).collect::<Vec<_>>();
        // Red to the left, nothing to the right of it: the edge fades, and never goes dark.
        let picture = gauge::Rgba { width: 8, height: 6, pixels: of(&|x, _| if x < 3 { [200, 10, 20, 255] } else { [0; 4] }), glass: of(&|_, y| [y as u8 * 10, 7, 0, 255]) };
        let small = squeeze(&picture, [4, 6]);
        assert_eq!((small.width, small.height, small.pixels.len(), small.glass.len()), (4, 6, 24, 24));
        assert_eq!(small.pixels[..4], [[200, 10, 20, 255], [200, 10, 20, 128], [0; 4], [0; 4]]);
        assert_eq!(small.glass[4 * 5], [50, 7, 0, 255]);
        let low = squeeze(&picture, [8, 2]);
        assert_eq!((low.pixels[0], low.pixels[3], low.glass[0][0], low.glass[8][0]), ([200, 10, 20, 255], [0; 4], 10, 40));
        let same = squeeze(&picture, [8, 6]);
        assert!(same.pixels == picture.pixels && same.glass == picture.glass);
    }

    #[test]
    fn beside_the_minimap_is_beside_the_one_there_is() {
        // Its edge at 1440 lines, on a HUD so wide for its height.
        let word = |ends: f32, wide: f32| (((ends / 1440.0 * 10_000.0).round() as u32) << 16) | (wide * 10_000.0).round() as u32;
        let (hd, uw) = (16.0 / 9.0, 3440.0 / 1440.0);
        let (home, edge) = (Moved::NOT, |scale: f32| Moved { edge: true, scale, always: false });
        let sized = |scale: f32| Moved { edge: false, scale, always: false };
        let native = |scale: f32| Moved { edge: false, scale, always: true };
        for (output, minimap, moved, at) in [
            // Not measured: as it always was.
            ((2560, 1440), 0, home, 626.0),
            ((1920, 1080), 0, home, 470.0),
            ((2560, 1440), word(598.0, hd), home, 626.0),
            ((3840, 2160), word(598.0, hd), home, 939.0),
            // The game's normal size (issue 22), on a wide screen too.
            ((2560, 1440), word(446.0, hd), home, 474.0),
            ((3440, 1440), word(446.0, uw), home, 474.0),
            // A 16:9 HUD in the middle of a wide screen.
            ((3440, 1440), word(446.0, hd), home, 440.0 + 474.0),
            // The port draws the minimap at the screen's edge, or in another size (larp-more-better's F10).
            // Its icons stick out more when it is larger, and its back stays behind.
            ((3440, 1440), word(598.0, hd), sized(1.5), 440.0 + 939.0),
            ((2560, 1080), word(598.0, hd), sized(1.25), 320.0 + 586.9),
            ((3440, 1440), word(598.0, hd), sized(0.5), 440.0 + 626.0),
            ((3440, 1440), word(446.0, hd), edge(1.0), 440.0 + 474.0),
            ((2560, 1080), word(598.0, hd), edge(1.5), 320.0 + 469.5),
            // Hardly wider than 16:9: past the back.
            ((2700, 1440), word(598.0, hd), edge(1.5), 939.0),
            // It does so only where the HUD leaves room beside it.
            ((2560, 1440), word(598.0, hd), edge(1.5), 626.0),
            ((3440, 1440), word(446.0, uw), edge(1.5), 474.0),
            // A native renderer makes it larger there too, but not at 4K.
            ((2560, 1440), word(598.0, hd), native(1.5), 939.0),
            ((2560, 1440), word(598.0, hd), native(0.5), 626.0),
            ((3840, 2160), word(598.0, hd), native(1.5), 939.0),
            // A HUD of the screen's shape on 16:10.
            ((2560, 1600), word(598.0, 1.6), home, 664.0 + 31.0),
            // Nonsense.
            ((2560, 1440), word(446.0, 0.2), home, 626.0),
        ] {
            let x = beside_map(output.0, output.1, minimap, moved);
            assert!((x - at).abs() <= 1.0, "{output:?} {minimap:#x} {moved:?}: {x}, not {at}");
        }
    }

    #[test]
    fn every_place_and_size_fits_on_screen_apart() {
        let m = menu();
        let strip = gauge::route::Directions { color: 0x40_E0D0, left: "12.4 km".into(), turn: Some((90, "850 m".into())) };
        let styles = (0..=gauge::WINDSHIELD).flat_map(|style| {
            let strip = strip.clone();
            [2, 11, 16].map(move |kind| Gauge { style, kind, route: (kind != 16).then(|| strip.clone()), ..tallest() })
        });
        // And with keys whose names take three rows.
        let numbers = |style| {
            let mut g = Gauge { style, ..tallest() };
            g.keys.iter_mut().enumerate().for_each(|(i, h)| h.keys = vec![format!("Num{i}")]);
            g
        };
        let styles = styles.chain((0..=gauge::WINDSHIELD).map(numbers));
        // How large they come out follows from the scale: drawn once, at the normal one.
        let whole = |p: gauge::Rgba| (p.width as f32 / 2.0, p.height as f32 / 2.0);
        // Not the menu, which has a line more on small screens.
        let mut menus = std::collections::HashMap::new();
        let mut wrong = Vec::new();
        for g in styles {
            let (gauge_w, gauge_h) = whole(gauge::render(&g, 2880).expect("gauge drawn"));
            for ((width, height), size, spot) in SCREENS.into_iter().flat_map(|s| SIZES.into_iter().flat_map(move |z| SPOTS.into_iter().chain(OWN).map(move |p| (s, z, p)))) {
                let l = Layout { spot, size, style: g.style, route: g.route.is_some() };
                let k = l.drawn_scale(lines(width, height));
                let [gw, gh] = [gauge_w, gauge_h].map(|n| (n * k).ceil() as u32);
                let (mw, mh) = *menus.entry(l.drawn_height(lines(width, height))).or_insert_with_key(|at| {
                    let p = gauge::render_menu(&m, *at).expect("menu drawn");
                    (p.width, p.height)
                });
                let (gx, gy) = speed_at((width, height), (gw, gh), l);
                let (mx, my) = gauge_menu_at((width, height), (mw, mh), gh, l);
                let on = gx + gw <= width && gy + gh <= height && mx + mw <= width && my + mh <= height;
                let apart = mx + mw <= gx + 1 || gx + gw <= mx + 1 || my + mh <= gy + 1 || gy + gh <= my + 1;
                if !(on && apart) {
                    wrong.push(format!("{width}x{height} {spot:?} {size} style {} kind {}: gauge {gx},{gy} {gw}x{gh}, menu {mx},{my} {mw}x{mh}{}", g.style, g.kind, if on { "" } else { ", off screen" }));
                }
            }
        }
        assert!(wrong.is_empty(), "{} wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// In a nearly square window with a wide gauge in the middle there is no room beside it: the menu goes over it, whole.
    #[test]
    fn the_menu_is_whole_in_a_nearly_square_window() {
        for (width, height) in [(1100, 1024), (1000, 1000), (900, 1024), (640, 640)] {
            for (x, y) in (0..=20).flat_map(|x| (0..=20).map(move |y| (x * (FULL / 20), y * (FULL / 20)))) {
                let l = Layout { spot: Spot::Own(x, y), size: 1.5, style: gauge::WINDSHIELD, route: true };
                let k = l.drawn_scale(lines(width, height));
                let (w, h, gauge_h) = ((340.0 * k) as u32, (400.0 * k) as u32, (420.0 * k) as u32);
                let (mx, my) = gauge_menu_at((width, height), (w.min(width), h), gauge_h, l);
                assert!(mx + w.min(width) <= width, "{width}x{height} {x},{y}: {mx},{my} {w}x{h}");
            }
        }
    }

    /// The small plate that shows while the gauge is moved stays on the screen, off the gauge.
    #[test]
    fn the_plate_for_moving_fits_too() {
        let m = moving_plate();
        for (width, height) in SCREENS {
            for size in SIZES {
                for spot in SPOTS.into_iter().chain(OWN) {
                    let l = Layout { spot, size, style: 0, route: false };
                    let (tall, k) = (l.drawn_height(lines(width, height)), l.drawn_scale(lines(width, height)));
                    let p = gauge::render_menu(&m, tall).expect("drawn");
                    let (gw, gh) = ((340.0 * k) as u32, (300.0 * k) as u32);
                    let (gx, gy) = speed_at((width, height), (gw, gh), l);
                    let (mx, my) = gauge_menu_at((width, height), (p.width, p.height), gh, l);
                    assert!(mx + p.width <= width && my + p.height <= height, "{width}x{height} {spot:?} {size}: {mx},{my}");
                    let apart = mx + p.width <= gx + 1 || gx + gw <= mx + 1 || my + p.height <= gy + 1 || gy + gh <= my + 1;
                    assert!(apart, "{width}x{height} {spot:?} {size}: gauge {gx},{gy} {gw}x{gh}, plate {mx},{my} {}x{}", p.width, p.height);
                }
            }
        }
    }

    /// As the host has it (`host::list_menu`).
    fn moving_plate() -> ListMenu {
        ListMenu {
            brand: "EVAIL".into(),
            title: "Move".into(),
            description: "Put the speedometer where you like.".into(),
            keys: vec![("Arrows".into(), "move".into()), ("Enter".into(), "keep".into()), ("Esc".into(), "cancel".into())],
            small: true,
            ..ListMenu::default()
        }
    }

    /// With GAUGE_PREVIEW_DIR set: whole screens at half size (`plass-<w>x<h>-<spot>-<size>.rgba`,
    /// width and height as two little-endian u32, then RGBA rows), the gauge and the menu laid in.
    #[test]
    fn layout_preview() {
        let Ok(dir) = std::env::var("GAUGE_PREVIEW_DIR") else { return };
        let (g, m) = (tallest(), menu());
        let cases = [
            ((1920, 1080), Spot::LowerRight, 1.0), ((1920, 1080), Spot::LowerMiddle, 1.0), ((1920, 1080), Spot::RightMiddle, 1.0),
            ((1920, 1080), Spot::LowerRight, 1.5), ((1920, 1080), Spot::RightMiddle, 1.5), ((3840, 2160), Spot::LowerRight, 0.8),
            ((3440, 1440), Spot::LowerRight, 1.0), ((3440, 1440), Spot::LowerMiddle, 1.25), ((5120, 1440), Spot::RightMiddle, 1.0),
            ((1920, 1080), Spot::LowerLeft, 1.0), ((2560, 1440), Spot::LowerLeft, 1.5), ((2560, 1440), Spot::BesideMap, 1.0),
            ((2560, 1440), Spot::Own(2_500, 3_000), 1.0), ((2560, 1440), Spot::Own(7_500, 5_000), 1.0), ((2560, 1440), Spot::Own(5_000, 9_000), 1.25),
        ];
        for ((width, height), spot, size) in cases {
            let l = Layout { spot, size, style: 0, route: false };
            let own = matches!(spot, Spot::Own(..));
            let g = Gauge { left: matches!(spot, Spot::LowerLeft | Spot::BesideMap | Spot::Own(..4_999, _)), ..g.clone() };
            let m = if own { moving_plate() } else { m.clone() };
            let at = l.drawn_height(height);
            let mut screen = vec![[38u8, 42, 50, 255]; (width * height) as usize];
            for (p, (x, y)) in [
                (gauge::render(&g, at).expect("drawn"), None),
                (gauge::render_menu(&m, at).expect("drawn"), Some(())),
            ]
            .map(|(p, menu)| {
                let xy = if menu.is_some() { gauge_menu_at((width, height), (p.width, p.height), 0, l) } else { speed_at((width, height), (p.width, p.height), l) };
                (p, xy)
            }) {
                for row in 0..p.height {
                    for col in 0..p.width {
                        let s = p.pixels[(row * p.width + col) as usize];
                        let d = &mut screen[((y + row) * width + x + col) as usize];
                        let a = s[3] as u32;
                        for c in 0..3 {
                            d[c] = ((s[c] as u32 * a + d[c] as u32 * (255 - a)) / 255) as u8;
                        }
                    }
                }
            }
            let (hw, hh) = (width / 2, height / 2);
            let mut bytes = Vec::with_capacity(8 + (hw * hh * 4) as usize);
            bytes.extend_from_slice(&hw.to_le_bytes());
            bytes.extend_from_slice(&hh.to_le_bytes());
            for y in 0..hh {
                for x in 0..hw {
                    bytes.extend_from_slice(&screen[(2 * y * width + 2 * x) as usize]);
                }
            }
            let name = format!("plass-{width}x{height}-{spot:?}-{}.rgba", (size * 100.0) as u32);
            std::fs::write(std::path::Path::new(&dir).join(name), bytes).expect("written");
        }
    }
}

/// Whether the pictures are HDR10 (PQ, BT.2020; the swap chain's colour space says).
pub(crate) fn hdr_active() -> bool {
    present::pq()
}

/// The HDR paper white in nits: that of the port's own interface.
pub(crate) fn paper_white() -> f32 {
    crate::port_map::paper_white()
}
