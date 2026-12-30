//! The speedometer's reading. As often as the game lets it: what the player sits in (its kind from
//! the vehicle roster, vehicle_kinds.rs, its name from the game, its top speed from
//! GET_VEHICLE_ESTIMATED_MAX_SPEED) and what it does (speed, gear and revs, height above the
//! ground, climb, heading, reversing), for the host to draw a gauge of that kind. On foot, in
//! cutscenes, in the pause menu, while the game's idle camera wanders and (Hide in first person) in first
//! person: hidden.
use alloc::string::String;
use alloc::vec::Vec;

use zrox::speedo::{self, Kind, Reading};
use zrox::{Flow, Game, ScriptHandle};

use crate::{natives, vehicle_kinds};

/// Helicopters by model name (the roster files them under aircraft, emergency or military).
const HELICOPTERS: [&str; 22] = [
    "buzzard", "maverick", "policemaverick", "supervolito", "swift", "volatus", "seasparrow", "valkyrie", "cargobob",
    "300h", "015a", "020", "akula", "annihilator", "savage", "hunter", "frogger", "havok", "sparrow", "skylift",
    "conada", "polmav",
];
/// Planes by model name (the rest of the aircraft are planes too; these are the military ones).
const PLANES: [&str; 6] = ["lazer", "titan", "volatol", "hydra", "besra", "jet"];
/// How long after the gauge first sees a vehicle its top speed is looked at again.
const SETTLES_MS: u64 = 3000;
const JET_SKIS: [&str; 1] = ["seashark"];
/// Electric cars by model name (in the game: Model S and Neon).
const ELECTRIC: [&str; 2] = ["raiden", "neon"];

/// The kind for a class of the game's list. The numbers are GTA V's (seen on 100 vehicles, 2026-12-23):
/// before, half of the game's vehicles had no kind and were drawn pale, as "CAR" (issue 13). `None` for
/// trains and the newer ones (29 has the G 63, a pickup and an old Rebel: the roster's kind, else off-road).
fn of_class(class: i32) -> Option<Kind> {
    Some(match class {
        0 => Kind::CityCar,
        // Sedans, coupes.
        1 | 3 => Kind::Car,
        2 => Kind::Suv,
        4 => Kind::MuscleCar,
        // Sports classics, sports cars, open wheels.
        5 | 6 | 22 => Kind::RaceCar,
        7 => Kind::SuperCar,
        8 => Kind::Motorcycle,
        9 => Kind::OffRoad,
        // Industrial, utility, vans, service, commercial.
        10 | 11 | 12 | 17 | 20 => Kind::Truck,
        13 => Kind::Bicycle,
        14 => Kind::Boat,
        15 => Kind::Helicopter,
        16 => Kind::Plane,
        18 => Kind::Emergency,
        19 => Kind::Military,
        _ => return None,
    })
}

/// What the timer keeps between readings.
#[derive(Default)]
pub struct State {
    kinds: Vec<(u64, usize)>,
    names: Vec<(u64, String)>,
    helicopters: Vec<u64>,
    planes: Vec<u64>,
    jet_skis: Vec<u64>,
    /// The vehicle model of the last reading, its kind, name and top speed.
    model: u64,
    /// Which vehicle that was (its slot among the game's): another of the same model may be tuned.
    vehicle: u32,
    kind: Option<Kind>,
    name: String,
    top: f32,
    /// The model is one of [`ELECTRIC`].
    electric: bool,
    /// The fastest a boat has gone since the player got in (m/s): see [`boat_top`].
    fastest: f32,
    /// How long a "plane" has hung in the air nearly still (then it is a helicopter).
    hovering_ms: u32,
    /// Until then the game may say another top speed of this vehicle.
    settles_ms: u64,
    /// The lowest this model was above the ground (m): a big plane stands higher than a small one flies.
    lowest: Option<f32>,
    /// When the last reading was taken (ms; the timer runs as often as the game lets it).
    last_ms: u64,
    /// A cutscene played at the last reading.
    cutscene: bool,
    /// The gauge was hidden for first person at the last reading.
    first_person: bool,
    /// The game's idle camera made the picture at the last reading.
    idle: bool,
    /// The game's pause menu (or a shop's) is open, on any of its pages.
    paused: bool,
    clock: Clock,
    /// The highest redline read in this vehicle (rpm, 0 none yet): the dial is scaled to it, so the
    /// scale stays put while driving (issue 9).
    redline: f32,
    /// The meters' first reading in this vehicle was written to the log.
    metered: bool,
    /// The gauge was hidden at the last reading.
    away: bool,
    rest: Rest,
    gate: Gate,
    flat: Flat,
    /// The electric car's power as it shows ([`power`], evened out), and whether its first was written to the log.
    power: f32,
    powered: bool,
    /// What the last reading shows on the minimap, if it can (`crate::map_form`).
    pub on_map: Option<crate::map_form::Shown>,
}

/// Whether the car stands in P (2026-12-28).
#[derive(Default)]
struct Gate {
    /// It has gone somewhere since the player got in.
    driven: bool,
    still_ms: u32,
}

impl Gate {
    /// Whether it is in P, `dt` ms after the last reading. In P from when the player gets in until it is `busy`
    /// (going, or its engine raced), and again when it has stood for a while, or at once with the `handbrake` on.
    fn in_park(&mut self, busy: bool, handbrake: bool, dt: u32) -> bool {
        self.driven |= busy;
        self.still_ms = if busy { 0 } else { self.still_ms.saturating_add(dt) };
        !busy && (!self.driven || handbrake || self.still_ms >= Rest::PARKED_MS)
    }
}

/// For how long a tyre has been flat: the game says so of a parked car's whole ones as the player gets in, for up to
/// half a second (seen 2026-12-28).
#[derive(Default)]
struct Flat {
    for_ms: u32,
}

impl Flat {
    const SURE_MS: u32 = 1500;

    /// `functions`, `dt` ms after the last reading, with the tyre among them only when it has been so for a while.
    fn sure(&mut self, functions: u32, dt: u32) -> u32 {
        let flat = functions & crate::functions::TYRE != 0;
        self.for_ms = if flat { self.for_ms.saturating_add(dt) } else { 0 };
        if self.for_ms >= Self::SURE_MS { functions } else { functions & !crate::functions::TYRE }
    }
}

/// For how long the vehicle has stood still with nothing going on (the Fade when parked row).
#[derive(Default)]
struct Rest {
    still_ms: u32,
    /// The vehicle's functions at the last reading.
    functions: u32,
}

impl Rest {
    /// Longer than a stop at a corner.
    const PARKED_MS: u32 = 4000;

    /// Whether it is parked, `dt` ms after the last reading: not for as long as it is `busy`, nor right after
    /// one of its functions was switched.
    fn parked(&mut self, busy: bool, functions: u32, dt: u32) -> bool {
        let stirred = core::mem::replace(&mut self.functions, functions) != functions;
        self.still_ms = if busy || stirred { 0 } else { self.still_ms.saturating_add(dt) };
        self.still_ms >= Self::PARKED_MS
    }
}

/// The game's own clock, which stops while the game is paused.
#[derive(Default)]
struct Clock {
    at: u32,
    /// When it last moved, by the mod's clock.
    moved_ms: u64,
}

impl Clock {
    /// So long without moving is no hitch.
    const STILL_MS: u64 = 700;

    /// Whether the game is paused: its menu says so, or did and the clock has not moved since (the
    /// menu says it is closed while one of its pages is open, such as Settings), or the clock has
    /// not moved for a while, whatever stopped it.
    fn paused(&mut self, was: bool, menu: bool, at: u32, now: u64) -> bool {
        // A clock that only says 0 tells nothing: it must not hide the gauge for good.
        let moved = at != self.at || self.moved_ms == 0 || at == 0;
        if moved {
            *self = Clock { at, moved_ms: now };
        }
        menu || !moved && (was || now.saturating_sub(self.moved_ms) >= Self::STILL_MS)
    }
}

impl State {
    fn learn(&mut self, g: &Game<'_>) {
        if self.kinds.is_empty() {
            self.kinds = vehicle_kinds::table();
            let keys = |names: &[&str]| names.iter().map(|n| vehicle_kinds::model_key(n)).collect::<Vec<u64>>();
            self.helicopters = keys(&HELICOPTERS);
            self.planes = keys(&PLANES);
            self.jet_skis = keys(&JET_SKIS);
        }
        if self.names.is_empty() {
            self.names = g
                .vehicle_models()
                .into_iter()
                .map(|m| (m.model.hash(), if m.name.is_empty() { m.label() } else { m.name }))
                .collect();
            self.names.sort_unstable_by_key(|e| e.0);
        }
    }

    /// The model's kind: by the class the game's own list gives it, else by the roster's.
    fn kind_of(&self, model: u64, class: Option<i32>) -> Kind {
        if self.jet_skis.contains(&model) {
            return Kind::JetSki;
        }
        // Before the class: one of them can be a "plane" that was seen hovering.
        if self.helicopters.contains(&model) {
            return Kind::Helicopter;
        }
        if let Some(kind) = class.and_then(of_class) {
            return kind;
        }
        if self.planes.contains(&model) {
            return Kind::Plane;
        }
        let cat = match self.kinds.binary_search_by_key(&model, |e| e.0) {
            Ok(i) => self.kinds[i].1,
            Err(_) => vehicle_kinds::NOT_SORTED,
        };
        match vehicle_kinds::CATEGORIES[cat] {
            "Super cars" => Kind::SuperCar,
            "Race cars" => Kind::RaceCar,
            "Muscle cars" => Kind::MuscleCar,
            "SUVs" => Kind::Suv,
            "Off-road" => Kind::OffRoad,
            "City cars" => Kind::CityCar,
            "Motorcycles" => Kind::Motorcycle,
            "Bicycles" => Kind::Bicycle,
            "Trucks, vans & utility" => Kind::Truck,
            "Emergency" => Kind::Emergency,
            "Military" => Kind::Military,
            "Boats" => Kind::Boat,
            "Aircraft" => Kind::Plane,
            // Pickups and the like, in the game's newest class.
            _ if class == Some(29) => Kind::OffRoad,
            _ => Kind::Car,
        }
    }

    /// Looks up what the vehicle is, when it is another than last time.
    fn identify(&mut self, g: &Game<'_>, v: &zrox::Vehicle<'_>, model: u64, handle: ScriptHandle) {
        let vehicle = v.slot();
        if self.kind.is_some() && model == self.model && vehicle == self.vehicle {
            // It may have been tuned while the gauge was hidden. While it shows, the dial's scale stays put, but for its
            // first moments: of a vehicle just made the game says too little at first (241 km/h, then 253, 2026-12-29).
            if self.away || self.top <= 0.0 || g.now_ms() < self.settles_ms {
                self.top = natives::vehicle_top_speed(g, handle).unwrap_or(self.top);
            }
            return;
        }
        self.learn(g);
        if model != self.model {
            self.lowest = None;
        }
        self.model = model;
        self.vehicle = vehicle;
        let (class, wheels) = (natives::vehicle_class(g, handle), v.wheel_count().ok());
        self.kind = Some(on_wheels(self.kind_of(model, class), wheels, v.drivetrain().is_some()));
        self.name = match self.names.binary_search_by_key(&model, |e| e.0) {
            Ok(i) => self.names[i].1.clone(),
            Err(_) => String::new(),
        };
        self.top = natives::vehicle_top_speed(g, handle).unwrap_or(0.0);
        self.settles_ms = g.now_ms() + SETTLES_MS;
        self.hovering_ms = 0;
        self.redline = 0.0;
        self.fastest = 0.0;
        self.metered = false;
        (self.gate, self.flat) = (Gate::default(), Flat::default());
        (self.power, self.powered) = (0.0, false);
        self.electric = ELECTRIC.iter().any(|n| vehicle_kinds::model_key(n) == model);
        let (gears, mark) = (v.forward_gears(), if v.electric_mark() { ", marked electric" } else { "" });
        zrox::log!("speedometer: {:?} \"{}\" top {:.0} km/h, class {class:?}, {wheels:?} wheels, {gears:?} gears{mark}", self.kind, self.name, self.top * 3.6);
    }

    /// What the dashboard's small meters show.
    fn meters(&mut self, g: &Game<'_>, v: &zrox::Vehicle<'_>, handle: ScriptHandle, electric: bool) -> speedo::Meters {
        let stores = v.stores().unwrap_or_default();
        let part = |s: Option<(f32, f32)>| s.map(|(capacity, level)| level / capacity);
        let engine = natives::engine_health(g, handle);
        if !self.metered {
            self.metered = true;
            zrox::log!("speedometer: petrol {:?}, engine {engine:?}, nitrous {:?}", stores.fuel, stores.nitrous);
        }
        speedo::Meters { fuel: part(stores.fuel), engine, nitrous: part(stores.nitrous), boosting: stores.boosting, electric, power: None }
    }

    /// An electric car's power as it shows, `dt` ms after the last reading, going `along` its nose at so many m/s.
    /// `None` when the game does not tell how far the pedals are down.
    fn power(&mut self, g: &Game<'_>, handle: ScriptHandle, along: f32, dt: u32) -> Option<f32> {
        let (throttle, brake) = (natives::control(g, handle, natives::THROTTLE), natives::control(g, handle, natives::BRAKE));
        if !self.powered {
            self.powered = true;
            zrox::log!("speedometer: electric, throttle {throttle:?}, brake {brake:?}");
        }
        let now = power(throttle?, brake.unwrap_or(0.0), along);
        self.power = evened(self.power, now, dt);
        Some(self.power)
    }

    /// Where the player is, how they face and how fast they go, in a vehicle that uses the roads.
    pub fn on_the_road(&mut self, g: &Game<'_>) -> Option<crate::route::Drive> {
        let me = g.player().ok()?;
        let v = me.vehicle().ok()??;
        self.identify(g, &v, v.model().ok()?.hash(), v.handle().ok()?);
        if matches!(self.kind, Some(Kind::Boat | Kind::JetSki | Kind::Helicopter | Kind::Plane)) {
            return None;
        }
        let me = v.position().ok()?;
        // The camera that follows the player, unless it is somewhere else for a moment.
        let camera = g.gameplay_camera().position;
        let eye = if camera.is_finite() && camera.distance(me) < 30.0 { camera } else { me };
        Some(crate::route::Drive { me, facing: v.heading().ok()?, speed: v.velocity().ok()?.length(), eye })
    }
}

/// What [`step`] shows.
pub struct Show {
    pub on: bool,
    /// The vehicle's keys above the gauge.
    pub keys: bool,
    pub mph: bool,

    /// The style has meters for the petrol, the engine and the nitrous.
    pub meters: bool,
    /// Not in first person, where the car has a dashboard of its own.
    pub hide_in_first_person: bool,
    /// The arc on the minimap is picked, and the game draws it: the host does not then.
    pub map_form: bool,
    /// It is the one in pieces, for the revs.
    pub map_pieces: bool,
    pub by_game: bool,
}

/// One reading: the gauge for the vehicle the player is in, or hidden.
pub fn step(g: &Game<'_>, s: &mut State, show: &Show) -> zrox::Result<Flow> {
    let Show { on, keys, mph, meters, hide_in_first_person, map_form, map_pieces, by_game } = *show;
    s.on_map = None;
    let now = g.now_ms();
    let dt = if s.last_ms == 0 { 100 } else { now.saturating_sub(s.last_ms).min(1000) as u32 };
    s.last_ms = now;
    let cutscene = g.cutscene_showing();
    if cutscene != s.cutscene {
        s.cutscene = cutscene;
        zrox::log!("speedometer: {}", if cutscene { "a cutscene plays, hidden" } else { "the cutscene is over" });
    }
    // Not on a black screen (into the game, back on the road), nor over the game's full map.
    let me = if on && !cutscene && !natives::faded_out(g) && !g.full_map_shown() { g.player().ok() } else { None };
    let vehicle = me.as_ref().and_then(|me| me.vehicle().ok().flatten());
    let first_person = hide_in_first_person && vehicle.is_some() && natives::first_person(g);
    if first_person != s.first_person {
        s.first_person = first_person;
        zrox::log!("speedometer: {}", if first_person { "first person, hidden" } else { "no longer hidden for first person" });
    }
    // The mod runs on in the pause menu, and the gauge would stand on the blurred picture there.
    // Its bars would cut the gauge off, and be taken for something the game shows in its corner.
    let idle = vehicle.is_some() && natives::idle_camera(g);
    if idle != s.idle {
        s.idle = idle;
        zrox::log!("speedometer: {}", if idle { "the idle camera wanders, hidden" } else { "the idle camera is over" });
    }
    let paused = vehicle.is_some() && s.clock.paused(s.paused, g.pause_menu_shown(), zrox::commands::game_timer(g), g.now_ms());
    if paused != s.paused {
        s.paused = paused;
        zrox::log!("speedometer: {}", if paused { "the pause menu is open, hidden" } else { "the pause menu is closed" });
    }
    let vehicle = vehicle.filter(|_| !first_person && !idle && !paused);
    let Some(v) = vehicle else {
        speedo::show(None);
        s.hovering_ms = 0;
        s.rest = Rest::default();
        // Out of the car and in again it is in P, but not for the gauge's being hidden on the way.
        if me.is_some_and(|me| me.vehicle().is_ok_and(|v| v.is_none())) {
            s.gate = Gate::default();
        }
        s.away = true;
        return Ok(Flow::Continue);
    };
    let model = v.model()?.hash();
    let handle = v.handle()?;
    s.identify(g, &v, model, handle);
    s.away = false;
    let mut kind = s.kind.unwrap_or(Kind::Car);
    let velocity = v.velocity()?;
    let speed = velocity.length();
    let flying = matches!(kind, Kind::Helicopter | Kind::Plane);
    let height = if flying { natives::height_above_ground(g, handle).unwrap_or(f32::NAN) } else { f32::NAN };
    if height.is_finite() {
        s.lowest = Some(s.lowest.map_or(height, |l| l.min(height)));
    }
    // A plane can't hang still in the air: one that does is a helicopter the name list missed.
    // (In the air is well above where it was lowest: a big plane's middle is over 4 m up on the ground.)
    // Not one that floats: the sea's bed may be far below it.
    let altitude = v.position()?.z;
    if kind == Kind::Plane && height > 4.0 && s.lowest.is_some_and(|l| height > l + 3.0) && speed < 6.0 && altitude > 6.0 {
        s.hovering_ms += dt;
        if s.hovering_ms >= 1500 {
            kind = Kind::Helicopter;
            s.kind = Some(kind);
            s.helicopters.push(model);
            zrox::log!("speedometer: \"{}\" hovers, so it is a helicopter", s.name);
        }
    } else {
        s.hovering_ms = 0;
    }
    let forward = v.basis()?[1];
    let mut flags = 0;
    let running = v.is_engine_on().unwrap_or(false);
    if running {
        flags |= speedo::ENGINE_ON;
    }
    if height > 2.0 {
        flags |= speedo::IN_AIR;
    }
    if keys {
        flags |= speedo::KEY_HINTS;
    }
    if mph {
        flags |= speedo::MPH;
    }
    // Heading in radians, 0 north and counter-clockwise; the compass turns the other way.
    let mut heading = 360.0 - v.heading()?.to_degrees();
    while heading < 0.0 {
        heading += 360.0;
    }
    while heading >= 360.0 {
        heading -= 360.0;
    }
    let drivetrain = v.drivetrain();
    let along = velocity.dot(forward);
    if backing_up(along, drivetrain.map(|(gear, _, _)| gear)) {
        flags |= speedo::REVERSING;
    }
    // The scale must not move while driving (issue 9): the highest redline read in this vehicle.
    let redline = drivetrain.map_or(0.0, |(_, _, redline)| redline);
    if redline > s.redline {
        s.redline = redline;
        let shift = v.shift_rpm().unwrap_or(f32::NAN);
        zrox::log!("speedometer: redline {:.0} rpm (the gearbox shifts at {:.0} now)", redline, shift);
    }
    let motor = !flying && !matches!(kind, Kind::Bicycle | Kind::Boat | Kind::JetSki);
    let forward_gears = v.forward_gears();
    let electric = motor && is_electric(s.electric, v.electric_mark(), forward_gears);
    let power = if electric && running { s.power(g, handle, along, dt) } else { electric.then_some(0.0) };
    let stores = if (meters || map_form) && motor { speedo::Meters { power, ..s.meters(g, &v, handle, electric) } } else { speedo::Meters::default() };
    speedo::meters(stores);
    // The key panel shows them, and the gauge's lamps.
    let car = motor && kind != Kind::Motorcycle;
    let functions = s.flat.sure(crate::functions::state(g, &v, car, motor), dt);
    // An aircraft hanging in the air is not parked, nor is a car whose engine is raced at the start line.
    let up = flying && !(height < 8.0 && s.lowest.is_some_and(|l| height <= l + 1.0));
    // (An engine that turns slowly, as a truck's, idles at a third of what it can.)
    let raced = drivetrain.is_some_and(|(_, rpm, _)| s.redline > 0.0 && rpm > (0.35 * s.redline).max(1200.0));
    // Up and down does not count: a boat rides the waves where it lies.
    let moving = zrox::Vec3 { z: 0.0, ..velocity }.length() > 0.5;
    if s.rest.parked(moving || up || raced, functions, dt) {
        flags |= speedo::PARKED;
    }
    let still = !(moving || raced);
    if s.gate.in_park(!still, still && natives::handbrake_on(g, handle), dt) && car && running {
        flags |= speedo::IN_PARK;
    }
    let top = if matches!(kind, Kind::Boat | Kind::JetSki) {
        s.fastest = s.fastest.max(speed);
        boat_top(s.top, s.fastest)
    } else {
        s.top
    };
    let r = Reading {
        speed,
        kind,
        top,
        height,
        altitude,
        climb: velocity.z,
        heading,
        // Bicycles, boats and aircraft have none.
        gear: drivetrain.map_or(i32::MIN, |(gear, _, _)| shown_gear(gear, kind == Kind::Motorcycle, if electric { Some(1) } else { forward_gears })),
        rpm: drivetrain.map_or(-1.0, |(_, rpm, _)| rpm),
        redline: if drivetrain.is_some() { s.redline } else { 0.0 },
        flags,
        functions,
        name: &s.name,
    };
    // The horizon of the dashboard and the head-up display, and how far a motorcycle leans.
    let turned = if flying || kind == Kind::Motorcycle { v.rotation().ok() } else { None };
    speedo::attitude(turned.map_or(f32::NAN, |t| t.pitch.to_degrees()), turned.map_or(f32::NAN, |t| t.roll.to_degrees()));
    if map_form && crate::map_form::fits(kind) {
        // A car's box counts reverse among its gears, a motorcycle's its first as 0.
        let gears = if electric { 0 } else { forward_gears.unwrap_or(0) + i32::from(kind == Kind::Motorcycle) };
        s.on_map = Some(crate::map_form::from_reading(&r, gears, &stores, map_pieces));
        if by_game {
            speedo::show(None);
            return Ok(Flow::Continue);
        }
    }
    speedo::show(Some(&r));
    Ok(Flow::Continue)
}

/// The kind of a vehicle with so many `wheels` that the game or the roster says is a `kind`: a police motorcycle
/// is in the class of the police cars, and one of the bicycles has an engine (its gears and revs were left out).
fn on_wheels(kind: Kind, wheels: Option<u32>, engine: bool) -> Kind {
    match kind {
        Kind::Bicycle if engine => Kind::Motorcycle,
        Kind::Bicycle | Kind::Boat | Kind::JetSki | Kind::Helicopter | Kind::Plane => kind,
        _ if wheels == Some(2) => Kind::Motorcycle,
        _ => kind,
    }
}

/// Whether it backs up, going `along` its nose at so many m/s: in a gear forward it only slides or spins that way.
/// The game's `gear` 0 is a car's reverse and a motorcycle's first.
fn backing_up(along: f32, gear: Option<i32>) -> bool {
    along < -0.5 && gear.is_none_or(|g| g == 0)
}

/// A boat's top speed for the scale of its bar, from the game's estimate `top` and the `fastest` it has gone (m/s).
/// With someone at the wheel the game estimates every boat alike (309 km/h, what its formula makes of a round
/// 100 m/s; seen 2026-12-28), and the bar hardly filled.
fn boat_top(top: f32, fastest: f32) -> f32 {
    const EVERY_BOAT: f32 = 85.0;
    const COMMON: f32 = 30.0;
    if top > EVERY_BOAT { COMMON } else { top }.max(fastest)
}

/// Whether a car is electric: one of those `known`, or one the game has a `mark` on for it, if it has no more
/// `forward` gears than such a car can have (the mark is not only theirs: the Banshee has it, and six gears).
fn is_electric(known: bool, mark: bool, forward: Option<i32>) -> bool {
    known || mark && forward.is_some_and(|n| n <= 2)
}

/// How hard an electric car's motor pulls (0 to 1) with its pedals so far down, going `along` its nose at so many
/// m/s, or below 0 how hard it holds the car back: a little with no pedal down, more on the brake, nothing at a stand.
fn power(throttle: f32, brake: f32, along: f32) -> f32 {
    let (throttle, brake) = (throttle.abs().min(1.0), brake.clamp(0.0, 1.0));
    // Backing up, the brake is what drives.
    let pull = if along < -0.5 { throttle.max(brake) } else { throttle };
    if pull > 0.02 { pull } else { -(0.2 + 0.8 * brake) * (along / 8.0).clamp(0.0, 1.0) }
}

/// `from` on its way to `to`, `dt` ms later: a key is down at once, a pedal takes its time.
fn evened(from: f32, to: f32, dt: u32) -> f32 {
    let next = from + (to - from) * (dt as f32 / 150.0).min(1.0);
    if (next - to).abs() < 0.005 { to } else { next }
}

/// The gear the gauge shows for the game's `gear`: -1 reverse, `i32::MIN` no number (D). A car's gear 0 is
/// reverse, a `motorcycle`'s is its first (measured 2026-12-24 for issue 17: a Sanchez pulls away in it, though
/// its gearbox counts a gear more than the forward ones, as a car's does). With a single gear forward there is no
/// number to show (issue 13), nor in an electric car, whose driver knows of no gears: the game gives the Neon two.
fn shown_gear(gear: i32, motorcycle: bool, forward: Option<i32>) -> i32 {
    match gear {
        0 if !motorcycle => -1,
        // None at all: an engine without a gearbox.
        _ if forward.is_none_or(|n| n <= 1) => i32::MIN,
        _ => gear + i32::from(motorcycle),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vehicle_kinds::model_key;

    #[test]
    fn parked_after_a_while_and_not_a_moment_longer() {
        let mut rest = Rest::default();
        assert!(!(0..39).any(|_| rest.parked(false, 0, 100)), "a red light");
        assert!(rest.parked(false, 0, 100) && rest.parked(false, 0, 16), "parked");
        assert!(!rest.parked(false, 2, 16) && !rest.parked(false, 2, 1000), "the hazard lights went on: a look at them");
        assert!(rest.parked(false, 2, 3000));
        assert!(!rest.parked(true, 2, 16), "off again");
        assert!(!rest.parked(false, 2, 16));
    }

    #[test]
    fn a_motorcycle_has_no_reverse_gear() {
        assert_eq!([0, 1, 2, 6].map(|g| shown_gear(g, false, Some(6))), [-1, 1, 2, 6], "a car");
        assert_eq!([0, 1, 2].map(|g| shown_gear(g, true, Some(5))), [1, 2, 3], "a Sanchez: 0 from standing to 43 km/h, 1 to 62, then 2");
        assert_eq!([0, 1, 2].map(|g| shown_gear(g, false, Some(1))), [-1, i32::MIN, i32::MIN], "an electric car: R or D");
        assert_eq!(shown_gear(0, true, Some(1)), i32::MIN, "an electric motorcycle");
        assert_eq!(shown_gear(0, true, None), i32::MIN, "a bicycle with an engine");
    }

    #[test]
    fn a_flat_tyre_shows_once_it_is_sure() {
        let (tyre, door) = (crate::functions::TYRE, 512);
        let mut flat = Flat::default();
        assert_eq!(flat.sure(tyre | door, 100), door, "a single picture");
        assert_eq!(flat.sure(door, 16), door);
        assert_eq!((0..14).map(|_| flat.sure(tyre, 100)).max(), Some(0), "getting in");
        assert_eq!(flat.sure(tyre | door, 100), tyre | door, "flat");
        assert_eq!(flat.sure(tyre, 16), tyre);
        assert_eq!(flat.sure(0, 16), 0, "mended");
    }

    #[test]
    fn in_park_until_it_goes_and_when_it_has_stood() {
        let mut gate = Gate::default();
        assert!(gate.in_park(false, false, 16), "just got in");
        assert!(!gate.in_park(true, false, 16), "going");
        assert!(!(0..39).any(|_| gate.in_park(false, false, 100)), "a red light");
        assert!(gate.in_park(false, false, 100), "parked");
        assert!(!gate.in_park(true, true, 16), "going with the handbrake on: a slide");
        assert!(gate.in_park(false, true, 16), "stopped with it on");
        assert!(!gate.in_park(false, false, 16), "and off it");
        let mut raced = Gate::default();
        assert!(!raced.in_park(true, true, 16) && !raced.in_park(false, false, 16), "raced at the start line");
    }

    #[test]
    fn what_an_electric_motor_does() {
        assert_eq!(power(1.0, 0.0, 0.0), 1.0, "off the line");
        assert_eq!(power(0.0, 0.0, 0.0), 0.0, "at a stand");
        assert_eq!(power(0.0, 1.0, 0.0), 0.0, "held on the brake");
        assert_eq!(power(0.0, 0.0, 20.0), -0.2, "rolling");
        assert_eq!(power(0.0, 1.0, 20.0), -1.0, "braking hard");
        assert_eq!(power(0.0, 1.0, -3.0), 1.0, "backing up on the brake");
        assert_eq!(power(-0.7, 0.0, -3.0), 0.7, "or on a throttle that says which way");
        assert_eq!(power(0.5, 1.0, 20.0), 0.5, "both feet");
        let mut p = 0.0;
        (0..60).for_each(|_| p = evened(p, 1.0, 16));
        assert_eq!(p, 1.0);
        assert!(evened(0.0, 1.0, 16) < 0.2 && evened(0.0, -1.0, 1000) == -1.0);
    }

    #[test]
    fn a_boats_bar_fills() {
        assert_eq!(boat_top(85.76, 0.0), 30.0, "the Hydroblast, and every other");
        assert_eq!(boat_top(85.76, 41.0), 41.0, "one that goes faster than most");
        assert_eq!(boat_top(26.4, 12.0), 26.4, "an estimate of its own");
    }

    #[test]
    fn electric_cars() {
        for name in ELECTRIC {
            assert!(vehicle_kinds::table().iter().any(|e| e.0 == model_key(name)), "{name} is in the roster");
        }
        assert!(is_electric(true, false, Some(2)), "the Neon, whatever its mark says");
        assert!(!is_electric(false, true, Some(6)), "the Banshee");
        assert!(is_electric(false, true, Some(1)) && is_electric(false, true, Some(2)), "one no list has");
        assert!(!is_electric(false, true, Some(6)), "a mark that stands for something else hides no gears");
        assert!(!is_electric(false, true, None) && !is_electric(false, false, Some(1)) && !is_electric(false, false, Some(6)));
    }

    #[test]
    fn a_car_that_spins_is_not_in_reverse() {
        assert!(!backing_up(-12.0, Some(3)) && !backing_up(-12.0, Some(1)), "a spin, a handbrake turn, down a hill");
        assert!(backing_up(-3.0, Some(0)) && backing_up(-3.0, None), "backing up, a boat too");
        assert!(!backing_up(-0.2, Some(0)) && !backing_up(8.0, Some(0)));
    }

    #[test]
    fn two_wheels_and_an_engine_make_a_motorcycle() {
        assert_eq!(on_wheels(Kind::Emergency, Some(2), true), Kind::Motorcycle, "the police's");
        assert_eq!(on_wheels(Kind::Bicycle, Some(2), true), Kind::Motorcycle, "the Aphid");
        for (kind, wheels) in [(Kind::Bicycle, Some(2)), (Kind::Boat, Some(0)), (Kind::Helicopter, Some(2)), (Kind::Emergency, Some(4)), (Kind::Truck, Some(6)), (Kind::Car, None)] {
            assert_eq!(on_wheels(kind, wheels, false), kind);
        }
    }

    /// As seen on 2026-12-24: the menu says it is closed while its Settings page is open.
    #[test]
    fn paused_on_every_page_of_the_menu() {
        let mut clock = Clock::default();
        let mut paused = false;
        let mut at = |menu: bool, timer: u32, now: u64| {
            paused = clock.paused(paused, menu, timer, now);
            paused
        };
        assert!(!at(false, 5000, 100) && !at(false, 5033, 133), "driving");
        assert!(at(true, 5033, 166), "the menu is up");
        assert!(at(false, 5033, 6000) && at(false, 5033, 8000), "Settings");
        assert!(at(true, 5033, 8300) && at(false, 5033, 9000), "back, and closing");
        assert!(!at(false, 5066, 9033), "driving on");
        assert!(!at(false, 5066, 9400), "a hitch hides nothing");
        assert!(!at(false, 5070, 9800) && !at(false, 5071, 10_500), "slow motion neither");
        assert!(at(false, 5071, 11_300), "stopped by something else");
        assert!(!at(false, 5100, 11_333));
        assert!(!at(false, 0, 20_000) && !at(false, 0, 30_000), "no clock to read");
    }

    /// Issue 13: the game's class decides, the roster only where it gives none.
    #[test]
    fn kinds() {
        let keys = |names: &[&str]| names.iter().map(|n| model_key(n)).collect::<Vec<u64>>();
        let s = State { kinds: vehicle_kinds::table(), helicopters: keys(&HELICOPTERS), planes: keys(&PLANES), jet_skis: keys(&JET_SKIS), ..State::default() };
        let unknown = model_key("a model no list has");
        for (class, kind) in [(0, Kind::CityCar), (1, Kind::Car), (6, Kind::RaceCar), (7, Kind::SuperCar), (8, Kind::Motorcycle), (18, Kind::Emergency), (29, Kind::OffRoad), (21, Kind::Car)] {
            assert_eq!(s.kind_of(unknown, Some(class)), kind, "class {class}");
        }
        assert_eq!(s.kind_of(model_key("dubsta"), Some(29)), Kind::Suv);
        assert_eq!(s.kind_of(model_key("seashark"), Some(14)), Kind::JetSki);
        assert_eq!(s.kind_of(model_key("buzzard"), Some(16)), Kind::Helicopter, "seen hovering, whatever its class");
        // A build without the command: as before.
        assert_eq!(s.kind_of(model_key("dubsta"), None), Kind::Suv);
        assert_eq!(s.kind_of(model_key("buzzard"), None), Kind::Helicopter);
        assert_eq!(s.kind_of(unknown, None), Kind::Car);
    }
}
