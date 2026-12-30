//! The vehicle's functions on keys: the menu's rows switch them, and the host's key panel above
//! the speedometer shows which of them are on (`zrox::speedo::Reading::functions`).
//!
//! The lights, the trunk, the hood, the lock and the engine are read from the vehicle, whoever switched
//! them (2026-12-28; before, only what was switched here showed). The windows cannot be read: what was
//! switched here is kept for the vehicle it was switched on, and forgotten for another one.
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use zrox::{Door, Error, Game, Result, Vehicle};

use crate::natives;

pub const HIGH_BEAM: u32 = 1;
pub const HAZARD: u32 = 2;
pub const WINDOWS: u32 = 4;
pub const TRUNK: u32 = 8;
pub const HOOD: u32 = 16;
pub const LOCKED: u32 = 32;
pub const ENGINE: u32 = 64;
/// The turn signals, one side each.
pub const LEFT: u32 = 128;
pub const RIGHT: u32 = 256;
/// Not functions but lamps all the same (2026-12-28): one of the side doors is open, one of the tyres burst.
pub const DOOR: u32 = 512;
pub const TYRE: u32 = 1024;

/// The vehicle's own switches for its lights, as the game's commands for them set (read in the game's
/// code 2026-12-28: SET_VEHICLE_FULLBEAM and the two for the indicators and the hazard lights each
/// switch one of the vehicle's parts, and GET_VEHICLE_PART_STATE reads them).
const LIGHTS: [(u32, u32); 4] = [(HIGH_BEAM, 0xE3A0_BAC9), (HAZARD, 0x4549_7C0D), (LEFT, 0xE91D_4563), (RIGHT, 0xF9C8_D7FC)];
/// A lid is open from this much of its way on.
const AJAR: f32 = 0.05;
/// Those that blink: should the switch follow the bulb, it stays on this long after it was last seen on.
const BLINKING: u32 = HAZARD | LEFT | RIGHT;
const HELD_MS: u64 = 700;
/// A function just switched here is as it was switched for so long: a lid takes its time to shut.
const LATELY_MS: u64 = 1200;

/// What was switched on here, and the vehicle that is for: its address, and its place among the
/// game's vehicles with the count of how often that was used (the game gives a vehicle that is
/// gone's address to a new one, whose lamps would be on then).
static ON: AtomicU32 = AtomicU32::new(0);
static FOR: AtomicUsize = AtomicUsize::new(0);
static FOR_SLOT: AtomicU32 = AtomicU32::new(0);
/// Those of them the vehicle itself has told of, since they were last switched here: from then on it alone
/// says whether they are on.
static TOLD: AtomicU32 = AtomicU32::new(0);
/// When each function was last switched here, and when each blinking one was last seen on (by its bit's
/// number; 0 never).
static SWITCHED_MS: Times = [const { AtomicU64::new(0) }; BITS];
static SEEN_MS: Times = [const { AtomicU64::new(0) }; BITS];
const BITS: usize = 9;
type Times = [AtomicU64; BITS];

/// Writes `ms` for the functions `bits`.
fn mark(times: &Times, bits: u32, ms: u64) {
    for (_, t) in times.iter().enumerate().filter(|(i, _)| bits >> i & 1 != 0) {
        t.store(ms, Ordering::Relaxed);
    }
}

/// The functions marked less than `within` ms before `now`.
fn since(times: &Times, now: u64, within: u64) -> u32 {
    let young = |t: &AtomicU64| Some(t.load(Ordering::Relaxed)).is_some_and(|t| t != 0 && now.saturating_sub(t) < within);
    times.iter().enumerate().filter(|(_, t)| young(t)).fold(0, |bits, (i, _)| bits | 1 << i)
}

/// Begins anew for another vehicle than the last.
fn look_at(v: &Vehicle<'_>) {
    if FOR.load(Ordering::Relaxed) != v.address() || FOR_SLOT.load(Ordering::Relaxed) != v.slot() {
        FOR.store(v.address(), Ordering::Relaxed);
        FOR_SLOT.store(v.slot(), Ordering::Relaxed);
        ON.store(0, Ordering::Relaxed);
        TOLD.store(0, Ordering::Relaxed);
        mark(&SWITCHED_MS, u32::MAX, 0);
        mark(&SEEN_MS, u32::MAX, 0);
    }
}

/// What the vehicle says is on now, of its lights and lids, and which lids it answers for (it says of one that it
/// is shut also when it has none, or lost it: the lamp must not stay lit then).
fn seen(v: &Vehicle<'_>) -> (u32, u32) {
    let lights = LIGHTS.iter().filter(|&&(_, part)| v.part_state(part).unwrap_or(false)).fold(0, |on, &(bit, _)| on | bit);
    let lids = [(TRUNK, Door::Trunk), (HOOD, Door::Hood)];
    lids.into_iter().fold((lights, 0), |(on, read), (bit, door)| match v.door_open_ratio(door) {
        Ok(open) => (if open > AJAR { on | bit } else { on }, read | bit),
        Err(_) => (on, read),
    })
}

/// What is on, from what was switched `here`, what the vehicle has `told` of and what is `seen` on now;
/// `lately` was just switched here. With it, what it has told of by now.
fn merged(here: u32, told: u32, seen: u32, lately: u32) -> (u32, u32) {
    let told = told | seen;
    let on = seen | here & !told;
    ((on & !lately) | (here & lately), told)
}

/// What is on, but for the lock and the engine.
fn switched(g: &Game<'_>, v: &Vehicle<'_>) -> u32 {
    look_at(v);
    let now = g.now_ms();
    let (seen, read) = seen(v);
    mark(&SEEN_MS, seen & BLINKING, now);
    let seen = seen | since(&SEEN_MS, now, HELD_MS);
    let lately = since(&SWITCHED_MS, now, LATELY_MS);
    let (on, told) = merged(ON.load(Ordering::Relaxed), TOLD.load(Ordering::Relaxed) | read, seen, lately);
    ON.store(on, Ordering::Relaxed);
    TOLD.store(told, Ordering::Relaxed);
    on
}

/// Switches `bit` for the vehicle the player is in. Whether it is on now.
pub fn toggle(g: &Game<'_>, bit: u32) -> Result<bool> {
    let me = g.player()?;
    let v = me.vehicle()?.ok_or(Error::Refused("you're not in a vehicle"))?;
    let h = v.handle()?;
    if bit == LOCKED {
        let locked = natives::door_lock_status(g, h).unwrap_or(1) >= 2;
        natives::set_doors_locked(g, h, !locked)?;
        return Ok(!locked);
    }
    let was = switched(g, &v);
    let now = was & bit == 0;
    match bit {
        HIGH_BEAM => natives::set_full_beam(g, h, now)?,
        HAZARD => {
            // Both indicators off first (a turn signal of the player's own), then the hazard
            // lights (2026-12-15: two indicator calls lit only the right side).
            let _ = natives::set_indicator(g, h, true, false);
            let _ = natives::set_indicator(g, h, false, false);
            natives::set_hazard_lights(g, h, now)?;
        }
        WINDOWS if now => natives::roll_down_windows(g, h)?,
        WINDOWS => {
            for i in 0..4 {
                natives::roll_up_window(g, h, i)?;
            }
        }
        TRUNK => natives::set_door(g, h, 5, now)?,
        HOOD => natives::set_door(g, h, 4, now)?,
        _ => return Err(Error::Refused("no such function")),
    }
    ON.store(if now { was | bit } else { was & !bit }, Ordering::Relaxed);
    TOLD.fetch_and(!bit, Ordering::Relaxed);
    // The hazard lights put the indicators out as well.
    mark(&SEEN_MS, if bit == HAZARD { BLINKING } else { bit }, 0);
    mark(&SWITCHED_MS, bit, g.now_ms());
    Ok(now)
}

/// Whether a tyre of `v` is flat: the game's own word for any of them, and for each by itself.
fn flat(g: &Game<'_>, v: &Vehicle<'_>) -> bool {
    v.handle().is_ok_and(|h| natives::tyre_burst(g, h)) || zrox::Wheel::ALL.into_iter().any(|w| v.is_tyre_burst(w, false).unwrap_or(false))
}

/// The functions on for `v`, and its doors and tyres where it has `doors` and `tyres`.
pub fn state(g: &Game<'_>, v: &Vehicle<'_>, doors: bool, tyres: bool) -> u32 {
    let mut on = switched(g, v);
    let sides = [Door::FrontLeft, Door::FrontRight, Door::RearLeft, Door::RearRight];
    if doors && sides.into_iter().any(|d| v.door_open_ratio(d).is_ok_and(|open| open > AJAR)) {
        on |= DOOR;
    }
    if tyres && flat(g, v) {
        on |= TYRE;
    }
    if v.is_engine_on().unwrap_or(false) {
        on |= ENGINE;
    }
    if v.handle().ok().and_then(|h| natives::door_lock_status(g, h)).unwrap_or(0) >= 2 {
        on |= LOCKED;
    }
    on
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lamps_follow_the_vehicle() {
        assert_eq!(merged(0, 0, HIGH_BEAM | LEFT, 0), (HIGH_BEAM | LEFT, HIGH_BEAM | LEFT), "switched on in the game");
        assert_eq!(merged(HIGH_BEAM, HIGH_BEAM, 0, 0).0, 0, "and off again there");
        assert_eq!(merged(TRUNK | WINDOWS, 0, 0, 0).0, TRUNK | WINDOWS, "a vehicle that says nothing: as switched here");
        assert_eq!(merged(TRUNK | WINDOWS, TRUNK | HOOD, 0, 0).0, WINDOWS, "no trunk on this one, and it says so");
        assert_eq!(merged(0, TRUNK, TRUNK, TRUNK).0, 0, "the trunk on its way shut");
        assert_eq!(merged(TRUNK, 0, 0, TRUNK).0, TRUNK, "and on its way up");
        assert_eq!(merged(WINDOWS, 0, HAZARD, 0).0, WINDOWS | HAZARD, "each on its own");
    }

    /// The hood was shut, and the high beam switched right after: the hood's lamp came on again until it was down.
    #[test]
    fn each_function_has_a_time_of_its_own() {
        let times: Times = [const { AtomicU64::new(0) }; BITS];
        mark(&times, HOOD, 1000);
        mark(&times, HIGH_BEAM, 1500);
        assert_eq!(since(&times, 1600, LATELY_MS), HOOD | HIGH_BEAM);
        assert_eq!(since(&times, 2300, LATELY_MS), HIGH_BEAM);
        assert_eq!(merged(0, HOOD, HOOD, since(&times, 1600, LATELY_MS)).0 & HOOD, 0, "still on its way down");
        mark(&times, u32::MAX, 0);
        assert_eq!(since(&times, 100, LATELY_MS), 0, "another vehicle");
        // The hazard lights' switch stands still while both bulbs blink: all three stay on in between.
        mark(&times, BLINKING, 5000);
        mark(&times, HAZARD, 5400);
        assert_eq!(since(&times, 5600, HELD_MS), BLINKING);
    }

    #[test]
    fn every_light_has_a_switch_of_its_own() {
        let (bits, parts) = LIGHTS.iter().fold((0, 0), |(b, p), &(bit, part)| (b | bit, p ^ part));
        assert_eq!(bits, HIGH_BEAM | BLINKING);
        assert_ne!(parts, 0);
    }
}
