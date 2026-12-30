//! Evail Speedometer: a gauge for each kind of vehicle (by default in the lower right corner), a key panel
//! above it for the vehicle's functions (high beams, hazard lights, windows, trunk, hood, lock,
//! engine), and a small menu for both. A Z-ROX mod: it reads the vehicle and switches its
//! functions in the game; the host (vodka with the Evail patch) draws the gauge, the panel and the
//! menu, in the gauge's look (`zrox::speedo::menu_look`).
//!
//! **F3** (on a pad: the right stick held in, then d-pad down) opens the menu: the speedometer and
//! the key panel on or off, km/h or mph, where it sits and how big it is, the menu's own key, and a
//! row for each vehicle function. Tab on a function's row gives it a key (the host keeps the keys in
//! `evail-keys.ini`); on the first start the functions get 1 to 7 where the game leaves them free.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod choices;
mod corner;
mod functions;
mod gauge;
mod glyphs;
mod hud;
mod map;
mod map_form;
mod map_movie;
mod natives;
mod route;
mod vehicle_kinds;

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};

use zrox::menu::{Event, Menu, MenuHandler, Page, Row};
use zrox::{Error, Flow, Game, Key, Mod, Result};

/// The speedometer shows in a vehicle.
static SPEEDO_ON: AtomicBool = AtomicBool::new(true);
/// The key panel shows above it.
static KEYS_ON: AtomicBool = AtomicBool::new(true);
/// The speed in mph (else km/h).
static MPH: AtomicBool = AtomicBool::new(false);
/// Where the gauge and the menu sit, and how big they are: indexes into [`PLACES`] and [`SIZES`].
static PLACE: AtomicUsize = AtomicUsize::new(0);
/// Where the player has put the gauge themselves (2026-12-29, the Move row), from the left and from the top in
/// ten-thousandths; [`NOWHERE`] until they do.
static OWN_X: AtomicU32 = AtomicU32::new(NOWHERE);
static OWN_Y: AtomicU32 = AtomicU32::new(NOWHERE);
const NOWHERE: u32 = u32::MAX;
static SIZE: AtomicUsize = AtomicUsize::new(1);
/// How the gauge looks (2026-12-18): an index into [`STYLES`].
static STYLE: AtomicUsize = AtomicUsize::new(0);
/// How much of the gauge's background shows, in percent (2026-12-28, issue 18): one of [`BACKGROUNDS`], or
/// whatever `store.txt` says.
static BACKGROUND: AtomicU32 = AtomicU32::new(100);
/// What becomes of the gauge when the vehicle is parked: an index into [`PARKED`].
static WHEN_PARKED: AtomicUsize = AtomicUsize::new(0);
/// The gauge is hidden in first person, where the vehicle's own dashboard shows (2026-12-18).
static HIDE_FIRST_PERSON: AtomicBool = AtomicBool::new(true);
/// The GPS route: directions above the gauge, and big arrows at the turns with a pin at the goal.
static ROUTE_HUD: AtomicBool = AtomicBool::new(true);
static ROUTE_ROAD: AtomicBool = AtomicBool::new(false);
/// How many arrows stand at a turn (2026-12-29, issue 19): an index into [`ARROWS`].
static ARROWS_AT_TURN: AtomicUsize = AtomicUsize::new(0);
/// Everything this mod draws is hidden (the Clean screen row, for pictures and videos). Not kept
/// across starts, so nobody wonders where the gauge went.
static CLEAN: AtomicBool = AtomicBool::new(false);

/// The Position row's places, as the host knows them, and their names.
const PLACES: [(u32, &str); 6] = [
    (zrox::speedo::LOWER_RIGHT, "Lower right"),
    (zrox::speedo::LOWER_MIDDLE, "Lower middle"),
    (zrox::speedo::BESIDE_MAP, "Beside map"),
    (zrox::speedo::LOWER_LEFT, "Lower left"),
    (zrox::speedo::RIGHT_MIDDLE, "Right middle"),
    (zrox::speedo::OWN, "Custom"),
];
/// What the menu says of a place: two short lines, or the end is cut off.
const fn place_told(id: u32) -> &'static str {
    match id {
        zrox::speedo::LOWER_MIDDLE => "In the middle of the bottom edge.",
        zrox::speedo::BESIDE_MAP => "Down on the left, right next to the minimap.",
        zrox::speedo::LOWER_LEFT => "The minimap's own corner. Only for playing with the minimap off.",
        zrox::speedo::RIGHT_MIDDLE => "In the middle of the right edge.",
        zrox::speedo::OWN => "Where you put it yourself. Move changes it.",
        _ => "In the lower right corner. It makes way for what the game shows there.",
    }
}

/// Where the player has put the gauge, if they have.
fn own_place() -> Option<(u32, u32)> {
    let at = (OWN_X.load(Relaxed), OWN_Y.load(Relaxed));
    (at.0 <= 10_000 && at.1 <= 10_000).then_some(at)
}

/// The place after `place` (an index into [`PLACES`]): the player's own only where there is one.
fn next_place(place: usize, own: bool) -> usize {
    let next = (place + 1) % PLACES.len();
    if PLACES[next].0 == zrox::speedo::OWN && !own { (next + 1) % PLACES.len() } else { next }
}

/// Keeps where the player has put the gauge, if they just have: the host has them move it.
fn take_place(g: &Game<'_>) -> Result<()> {
    let Some((x, y)) = zrox::speedo::placed() else { return Ok(()) };
    OWN_X.store(x, Relaxed);
    OWN_Y.store(y, Relaxed);
    let own = PLACES.iter().position(|&(id, _)| id == zrox::speedo::OWN).unwrap_or(0);
    PLACE.store(own, Relaxed);
    send_layout();
    zrox::log!("position: {} ({x}, {y})", PLACES[own].1);
    let store = g.store();
    store.set("own_place_x", x)?;
    store.set("own_place_y", y)?;
    store.set("position", PLACES[own].0)
}

/// The Size row's sizes in percent, and their names.
const SIZES: [(u32, &str); 4] = [(80, "Small"), (100, "Normal"), (125, "Large"), (150, "Extra large")];

/// The Style row's styles, as the host knows them, and their names.
const STYLES: [(u32, &str); 6] = [
    (zrox::speedo::STANDARD, "Standard"),
    (zrox::speedo::MINIMAL, "Minimal"),
    (zrox::speedo::DASHBOARD, "Dashboard"),
    (zrox::speedo::WINDSHIELD, "Windshield"),
    (ON_MAP, "Map arc"),
    (REVS_ON_MAP, "Map arc, revs"),
];
/// The arc joined to the minimap (2026-12-30), which the game draws (`map_movie`): the host has no such style. Where
/// it can't be, as for an aircraft, the standard gauge shows.
const ON_MAP: u32 = 4;
/// The same in slanted pieces, for the revs.
const REVS_ON_MAP: u32 = 5;

fn is_on_map(style: u32) -> bool {
    matches!(style, ON_MAP | REVS_ON_MAP)
}

fn style_now() -> u32 {
    STYLES[STYLE.load(Relaxed) % STYLES.len()].0
}

/// The Background row's steps in percent, and their names.
const BACKGROUNDS: [(u32, &str); 4] = [(100, "Frosted"), (65, "Light"), (30, "Clear"), (0, "Off")];

/// The Fade when parked row's choices: how much of the gauge goes, in percent, and their names.
const PARKED: [(u32, &str); 3] = [(0, "Off"), (65, "Dim"), (100, "Hide")];

/// The Arrows row's choices: how many stand at a turn, 0 for the whole row, and their names.
const ARROWS: [(usize, &str); 3] = [(0, "Full row"), (3, "Three"), (1, "One")];

/// What the chosen style is: the menu has room for two lines.
fn style_told(style: u32) -> &'static str {
    match style {
        zrox::speedo::MINIMAL => "The numbers, and the lamps that are on.",
        zrox::speedo::DASHBOARD => "Two dials as in a real car, with fuel, engine and nitrous.",
        ON_MAP => "The dial's arc round the minimap's corner. It has one place and one size.",
        REVS_ON_MAP => "The same arc in pieces, for the revs. It has one place and one size.",
        zrox::speedo::WINDSHIELD => "Numbers on the screen without a box, with fuel, engine and nitrous.",
        _ => "A dial made for what you drive, with fuel and engine.",
    }
}

/// The step after `percent`, also from one in between.
fn next_background(percent: u32) -> u32 {
    BACKGROUNDS.iter().map(|&(p, _)| p).find(|&p| p < percent).unwrap_or(BACKGROUNDS[0].0)
}

fn background_named(percent: u32) -> String {
    BACKGROUNDS.iter().find(|&&(p, _)| p == percent).map_or_else(|| alloc::format!("{percent} %"), |&(_, name)| name.into())
}

/// A row of the menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Item {
    Speedo,
    /// Opens the page of this number in [`PAGES`].
    Open(usize),
    MenuKey,
    Style,
    Background,
    Size,
    Place,
    Move,
    Units,
    FirstPerson,
    Parked,
    Clean,
    RouteHud,
    RouteWorld,
    Arrows,
    Keys,
    /// One of [`FUNCTIONS`].
    Function(usize),
}

/// The menu's pages (2026-12-28; before, one long list): each one's title, what the row that opens it
/// says of it, and its rows. The first is where the menu opens; a page's number is its place here.
/// No label is on two pages: a key is kept with the row's label alone, so it follows the row to
/// whichever page it is on.
const PAGES: [(&str, &str, &[Item]); 5] = [
    ("Evail's DriveHUD", "", &[Item::Speedo, Item::Open(1), Item::Open(2), Item::Open(3), Item::Open(4), Item::MenuKey]),
    ("Look", "Style, background, size, position and units.", &[Item::Style, Item::Background, Item::Size, Item::Place, Item::Move, Item::Units]),
    ("Visibility", "When the speedometer hides or fades, and a clean screen for pictures.", &[Item::FirstPerson, Item::Parked, Item::Clean]),
    ("Route", "Your GPS route above the speedometer and out in the world.", &[Item::RouteHud, Item::RouteWorld, Item::Arrows]),
    (
        "Vehicle",
        "Lights, windows, trunk, hood, lock and engine, their keys and the key panel.",
        &[
            Item::Keys, Item::Function(0), Item::Function(1), Item::Function(2), Item::Function(3), Item::Function(4), Item::Function(5), Item::Function(6),
        ],
    ),
];

/// The vehicle functions, in row order: the row's label (the host's key panel finds a function's
/// key by it), what it does, and its bit in `functions.rs`.
const FUNCTIONS: [(&str, &str, u32); 7] = [
    ("High beams", "Full beam on or off. With the headlights off it only flashes.", functions::HIGH_BEAM),
    ("Hazard lights", "Both indicators blinking, or off.", functions::HAZARD),
    ("Windows", "All windows down, or up again.", functions::WINDOWS),
    ("Trunk", "Opens or shuts the trunk.", functions::TRUNK),
    ("Hood", "Opens or shuts the hood.", functions::HOOD),
    ("Lock doors", "Locks or unlocks the doors.", functions::LOCKED),
    ("Engine", "Starts or stops the engine. A stopped engine stays off.", functions::ENGINE),
];

#[cfg(not(test))]
zrox::register!(register);

fn register(m: &mut Mod) {
    zrox::speedo::menu_look(1);
    // The host sends this key for whichever one the player has picked.
    m.menu(Key::F4, SpeedoMenu);
    m.on_unload(|_| {
        zrox::speedo::show(None);
        Ok(())
    });
    m.on_start(|g| {
        let store = g.store();
        SPEEDO_ON.store(store.get_bool("speedometer").unwrap_or(true), Relaxed);
        KEYS_ON.store(store.get_bool("key_panel").unwrap_or(true), Relaxed);
        MPH.store(store.get_bool("mph").unwrap_or(false), Relaxed);
        let part = |name: &str| store.get_i64(name).and_then(|n| u32::try_from(n).ok()).filter(|n| *n <= 10_000).unwrap_or(NOWHERE);
        OWN_X.store(part("own_place_x"), Relaxed);
        OWN_Y.store(part("own_place_y"), Relaxed);
        let place = store
            .get_i64("position")
            .and_then(|p| PLACES.iter().position(|&(id, _)| i64::from(id) == p))
            .filter(|&p| PLACES[p].0 != zrox::speedo::OWN || own_place().is_some())
            .unwrap_or(0);
        let size = store.get_i64("size").and_then(|s| SIZES.iter().position(|&(pct, _)| i64::from(pct) == s)).unwrap_or(1);
        PLACE.store(place, Relaxed);
        SIZE.store(size, Relaxed);
        let style = store.get_i64("style").and_then(|s| STYLES.iter().position(|&(id, _)| i64::from(id) == s)).unwrap_or(0);
        STYLE.store(style, Relaxed);
        BACKGROUND.store(store.get_i64("background").map_or(100, |p| p.clamp(0, 100) as u32), Relaxed);
        let parked = store.get_i64("fade_when_parked").and_then(|p| PARKED.iter().position(|&(gone, _)| i64::from(gone) == p)).unwrap_or(0);
        WHEN_PARKED.store(parked, Relaxed);
        HIDE_FIRST_PERSON.store(store.get_bool("hide_in_first_person").unwrap_or(true), Relaxed);
        ROUTE_HUD.store(store.get_bool("route_in_hud").unwrap_or(true), Relaxed);
        ROUTE_ROAD.store(store.get_bool("route_on_road").unwrap_or(false), Relaxed);
        let arrows = store.get_i64("arrows").and_then(|a| ARROWS.iter().position(|&(n, _)| i64::try_from(n) == Ok(a))).unwrap_or(0);
        ARROWS_AT_TURN.store(arrows, Relaxed);
        send_layout();
        zrox::log!(
            "hide in first person: {}, route in HUD: {}, route in world: {}, arrows: {}",
            on_off(HIDE_FIRST_PERSON.load(Relaxed)),
            on_off(ROUTE_HUD.load(Relaxed)),
            on_off(ROUTE_ROAD.load(Relaxed)),
            ARROWS[arrows].1
        );
        zrox::log!("background: {}, fade when parked: {}", background_named(BACKGROUND.load(Relaxed)), PARKED[parked].1);
        zrox::log!(
            "speedometer: {}, key panel: {}, {}, {}, {}, {}",
            on_off(SPEEDO_ON.load(Relaxed)),
            on_off(KEYS_ON.load(Relaxed)),
            STYLES[style].1,
            if MPH.load(Relaxed) { "mph" } else { "km/h" },
            PLACES[place].1,
            SIZES[size].1
        );
        // As often as the game lets it: the gear and the revs change fast.
        let mut gauge = gauge::State::default();
        let mut route = route::State::default();
        let mut corner = corner::State::default();
        let mut map = map::State::default();
        let (mut movie, mut by_game) = (map_movie::State::default(), false);
        hud::start();
        g.every(1, move |g| {
            if let Err(e) = take_choices(g) {
                zrox::log!("choices: not kept: {e:?}");
            }
            let clean = CLEAN.load(Relaxed);
            let show = gauge::Show {
                on: SPEEDO_ON.load(Relaxed) && !clean,
                keys: KEYS_ON.load(Relaxed),
                mph: MPH.load(Relaxed),
                meters: STYLES[STYLE.load(Relaxed) % STYLES.len()].0 != zrox::speedo::MINIMAL,
                hide_in_first_person: HIDE_FIRST_PERSON.load(Relaxed),
                map_form: is_on_map(style_now()),
                map_pieces: style_now() == REVS_ON_MAP,
                by_game,
            };
            let arrows = ARROWS[ARROWS_AT_TURN.load(Relaxed) % ARROWS.len()].0;
            route::step(g, &mut route, &mut gauge, show.on && ROUTE_HUD.load(Relaxed), ROUTE_ROAD.load(Relaxed) && !clean, arrows);
            if gauge::step(g, &mut gauge, &show).is_err() {
                zrox::speedo::show(None);
                gauge.on_map = None;
            }
            by_game = map_movie::step(g, &mut movie, gauge.on_map.take(), map::right());
            // Kept also when the menu closed at once.
            if let Err(e) = take_place(g) {
                zrox::log!("position: not kept: {e:?}");
            }
            corner::step(g, &mut corner);
            map::step(g, &mut map, show.on && (show.map_form || PLACES[PLACE.load(Relaxed) % PLACES.len()].0 == zrox::speedo::BESIDE_MAP));
            Ok(Flow::Continue)
        });
        Ok(())
    });
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

/// Takes what the host's other menu has changed, and tells it how things stand (`choices`).
fn take_choices(g: &Game<'_>) -> Result<()> {
    if let Some(new) = choices::wanted() {
        let store = g.store();
        let on = new.style != choices::NO_GAUGE;
        if SPEEDO_ON.swap(on, Relaxed) != on {
            store.set("speedometer", on)?;
        }
        // Each of those the lists have; a place of one's own only where there is one.
        let own = own_place().is_some();
        for (at, to, key) in [
            (&STYLE, STYLES.iter().position(|s| s.0 == new.style), "style"),
            (&PLACE, PLACES.iter().position(|p| p.0 == new.place && (p.0 != zrox::speedo::OWN || own)), "position"),
            (&SIZE, SIZES.iter().position(|s| s.0 == new.size), "size"),
        ] {
            if to.is_some_and(|to| at.swap(to, Relaxed) != to) {
                store.set(key, match key { "style" => new.style, "position" => new.place, _ => new.size })?;
            }
        }
        if MPH.swap(new.mph, Relaxed) != new.mph {
            store.set("mph", new.mph)?;
        }
        if HIDE_FIRST_PERSON.swap(new.hide_in_first_person, Relaxed) != new.hide_in_first_person {
            store.set("hide_in_first_person", new.hide_in_first_person)?;
        }
        send_layout();
        zrox::log!("from the game's settings: speedometer {}, {}, {}", on_off(on), STYLES[STYLE.load(Relaxed) % STYLES.len()].1, PLACES[PLACE.load(Relaxed) % PLACES.len()].1);
    }
    choices::tell(choices_now());
    Ok(())
}

fn choices_now() -> choices::Choices {
    choices::Choices {
        style: if SPEEDO_ON.load(Relaxed) { style_now() } else { choices::NO_GAUGE },
        place: PLACES[PLACE.load(Relaxed) % PLACES.len()].0,
        size: SIZES[SIZE.load(Relaxed) % SIZES.len()].0,
        mph: MPH.load(Relaxed),
        hide_in_first_person: HIDE_FIRST_PERSON.load(Relaxed),
    }
}

/// Tells the host where to draw the gauge and the menu, and how big.
fn send_layout() {
    let (place, _) = PLACES[PLACE.load(Relaxed) % PLACES.len()];
    let (percent, _) = SIZES[SIZE.load(Relaxed) % SIZES.len()];
    zrox::speedo::own_place(own_place());
    zrox::speedo::layout(place, percent);
    zrox::speedo::style(if is_on_map(style_now()) { zrox::speedo::STANDARD } else { style_now() });
    zrox::speedo::route_strip(ROUTE_HUD.load(Relaxed));
    zrox::speedo::look(BACKGROUND.load(Relaxed), PARKED[WHEN_PARKED.load(Relaxed) % PARKED.len()].0);
}

/// The row for `item`, as things stand.
fn row(item: Item) -> Row {
    match item {
        Item::Speedo => Row::toggle("Speedometer", SPEEDO_ON.load(Relaxed))
            .description("A gauge made for what you drive. Hidden on foot and in cutscenes."),
        Item::Open(page) => Row::submenu(PAGES[page].0).description(PAGES[page].1),
        // The host asks for the key and keeps it (it knows the row by its label).
        Item::MenuKey => Row::action("Menu key").description("The key that opens this menu. Enter, then the new key."),
        Item::Style => Row::action("Style")
            .detail(STYLES[STYLE.load(Relaxed) % STYLES.len()].1)
            .description(style_told(STYLES[STYLE.load(Relaxed) % STYLES.len()].0)),
        Item::Background => Row::action("Background")
            .detail(background_named(BACKGROUND.load(Relaxed)))
            .description("How much of the glass behind the speedometer shows. Windshield has none."),
        Item::Units => Row::action("Units")
            .detail(if MPH.load(Relaxed) { "mph" } else { "km/h" })
            .description("The speed in km/h or mph. Boats and aircraft show knots too."),
        Item::Place => Row::action("Position")
            .detail(PLACES[PLACE.load(Relaxed) % PLACES.len()].1)
            .description(place_told(PLACES[PLACE.load(Relaxed) % PLACES.len()].0)),
        // The host moves it (it knows the row by its label) and says where it is put.
        Item::Move => Row::action("Move").description("Put the speedometer anywhere on the screen, with the arrow keys or the D-pad."),
        Item::Size => Row::action("Size")
            .detail(SIZES[SIZE.load(Relaxed) % SIZES.len()].1)
            .description("How big the speedometer and this menu are: small, normal, large or extra large."),
        Item::FirstPerson => Row::toggle("Hide in first person", HIDE_FIRST_PERSON.load(Relaxed))
            .description("Hides the speedometer in first person, where the vehicle's own dashboard shows."),
        Item::Parked => Row::action("Fade when parked")
            .detail(PARKED[WHEN_PARKED.load(Relaxed) % PARKED.len()].1)
            .description("Dims or hides the speedometer after a few seconds at a standstill, until you drive."),
        Item::RouteHud => Row::toggle("Route in HUD", ROUTE_HUD.load(Relaxed))
            .description("The next turn and the distance left, above the speedometer in the route's colour."),
        Item::RouteWorld => Row::toggle("Route in world", ROUTE_ROAD.load(Relaxed)).description(if zrox::speedo::arrows_elsewhere(true) {
            "A pin at the goal. x3GPS shows the arrows to your own mark and on missions."
        } else if zrox::speedo::arrows_elsewhere(false) {
            "A pin at the goal. x3GPS shows the arrows to your own mark, DriveHUD on other routes."
        } else {
            "Big arrows at the next turn and a pin at the goal. They show earlier the faster you drive."
        }),
        Item::Arrows => Row::action("Arrows")
            .detail(ARROWS[ARROWS_AT_TURN.load(Relaxed) % ARROWS.len()].1)
            .description("How many arrows Route in world shows at a turn: a full row, three, or one big one."),
        Item::Clean => Row::toggle("Clean screen", CLEAN.load(Relaxed))
            .description("Hides everything this mod shows, for pictures and videos. Tab: give it a key."),
        Item::Keys => Row::toggle("Key panel", KEYS_ON.load(Relaxed))
            .description("Your keys for the vehicle's functions above the speedometer, each lit while it is on."),
        Item::Function(which) => {
            let (label, what, _) = FUNCTIONS[which];
            Row::action(label).description(alloc::format!("{what} Tab: change its key."))
        }
    }
}

/// Whether a row does nothing with the arc on the minimap: such a row is not shown then.
fn is_for_the_box(item: Item) -> bool {
    matches!(item, Item::Background | Item::Size | Item::Place | Item::Move | Item::Parked | Item::RouteHud | Item::Keys)
}

/// The rows of a page that do something now.
fn items(page: usize) -> impl Iterator<Item = Item> {
    items_with(page, is_on_map(style_now()))
}

fn items_with(page: usize, on_map: bool) -> impl Iterator<Item = Item> {
    PAGES.get(page).map_or(&[][..], |p| p.2).iter().copied().filter(move |&i| !(on_map && is_for_the_box(i)))
}

fn rows(page: usize) -> Vec<Row> {
    items(page).map(row).collect()
}

fn page(page: usize) -> Page {
    Page::new(page as u32, PAGES[page].0, rows(page))
}

/// The row picked on a page.
fn item_at(page: u32, row: usize) -> Option<Item> {
    items(page as usize).nth(row)
}

/// Shows what the rows of the open page are set to now.
fn show_rows(menu: &mut Menu) {
    if let Some(open) = menu.page_mut() {
        open.set_rows(rows(open.id as usize));
    }
}

struct SpeedoMenu;

impl MenuHandler for SpeedoMenu {
    fn open(&mut self, _g: &Game<'_>) -> Result<Page> {
        Ok(page(0))
    }

    fn page_of(&self, label: &str) -> Option<&'static str> {
        PAGES.iter().skip(1).find(|(_, _, items)| items.iter().any(|&i| row(i).label == label)).map(|&(title, _, _)| title)
    }

    fn event(&mut self, g: &Game<'_>, menu: &mut Menu, event: Event) -> Result<()> {
        let (item, on) = match event {
            Event::Selected { page, row } => (item_at(page, row), false),
            Event::Toggled { page, row, on } => (item_at(page, row), on),
            _ => return Ok(()),
        };
        let Some(item) = item else { return Ok(()) };
        match item {
            Item::Open(which) => menu.push(page(which)),
            Item::Speedo => {
                SPEEDO_ON.store(on, Relaxed);
                g.store().set("speedometer", on)?;
                if !on {
                    zrox::speedo::show(None);
                }
                zrox::log!("speedometer: {}", on_off(on));
            }
            Item::Keys => {
                KEYS_ON.store(on, Relaxed);
                g.store().set("key_panel", on)?;
                zrox::log!("key panel: {}", on_off(on));
            }
            Item::Units => {
                let mph = !MPH.load(Relaxed);
                MPH.store(mph, Relaxed);
                g.store().set("mph", mph)?;
                show_rows(menu);
                zrox::log!("units: {}", if mph { "mph" } else { "km/h" });
            }
            Item::Style => {
                let style = (STYLE.load(Relaxed) + 1) % STYLES.len();
                STYLE.store(style, Relaxed);
                g.store().set("style", STYLES[style].0)?;
                send_layout();
                show_rows(menu);
                zrox::log!("style: {}", STYLES[style].1);
            }
            Item::Background => {
                let percent = next_background(BACKGROUND.load(Relaxed));
                BACKGROUND.store(percent, Relaxed);
                g.store().set("background", percent)?;
                send_layout();
                show_rows(menu);
                zrox::log!("background: {}", background_named(percent));
            }
            Item::Parked => {
                let parked = (WHEN_PARKED.load(Relaxed) + 1) % PARKED.len();
                WHEN_PARKED.store(parked, Relaxed);
                g.store().set("fade_when_parked", PARKED[parked].0)?;
                send_layout();
                show_rows(menu);
                zrox::log!("fade when parked: {}", PARKED[parked].1);
            }
            Item::FirstPerson => {
                HIDE_FIRST_PERSON.store(on, Relaxed);
                g.store().set("hide_in_first_person", on)?;
                zrox::log!("hide in first person: {}", on_off(on));
            }
            Item::RouteHud => {
                ROUTE_HUD.store(on, Relaxed);
                g.store().set("route_in_hud", on)?;
                send_layout();
                zrox::log!("route in HUD: {}", on_off(on));
            }
            Item::RouteWorld => {
                ROUTE_ROAD.store(on, Relaxed);
                g.store().set("route_on_road", on)?;
                zrox::log!("route in world: {}", on_off(on));
            }
            Item::Arrows => {
                let arrows = (ARROWS_AT_TURN.load(Relaxed) + 1) % ARROWS.len();
                ARROWS_AT_TURN.store(arrows, Relaxed);
                g.store().set("arrows", ARROWS[arrows].0 as i64)?;
                show_rows(menu);
                zrox::log!("arrows: {}", ARROWS[arrows].1);
            }
            Item::Clean => {
                // No notice: it would be on the picture.
                CLEAN.store(on, Relaxed);
                if on {
                    zrox::speedo::show(None);
                }
                zrox::log!("clean screen: {}", on_off(on));
            }
            Item::Place => {
                let place = next_place(PLACE.load(Relaxed), own_place().is_some());
                PLACE.store(place, Relaxed);
                g.store().set("position", PLACES[place].0)?;
                send_layout();
                show_rows(menu);
                zrox::log!("position: {}", PLACES[place].1);
            }
            Item::Size => {
                let size = (SIZE.load(Relaxed) + 1) % SIZES.len();
                SIZE.store(size, Relaxed);
                g.store().set("size", SIZES[size].0)?;
                send_layout();
                show_rows(menu);
                zrox::log!("size: {}", SIZES[size].1);
            }
            Item::Function(which) => {
                let (label, _, bit) = FUNCTIONS[which];
                // No notice: the key panel's icon shows what it is now.
                let on = if bit == functions::ENGINE {
                    let me = g.player()?;
                    let v = me.vehicle()?.ok_or(Error::Refused("you're not in a vehicle"))?;
                    let on = !v.is_engine_on()?;
                    v.set_engine_on(on, true, !on)?;
                    on
                } else {
                    functions::toggle(g, bit)?
                };
                zrox::log!("vehicle function: {label}: {}", on_off(on));
            }
            // The host sends it when the gauge has been put somewhere, so that the Position row says so.
            Item::Move => {
                take_place(g)?;
                show_rows(menu);
            }
            // The host's own.
            Item::MenuKey => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_background_goes_down_a_step_at_a_time() {
        let mut at = 100;
        let steps: Vec<u32> = (0..5).map(|_| { let was = at; at = next_background(at); was }).collect();
        assert_eq!(steps, [100, 65, 30, 0, 100]);
        // One from store.txt between two steps.
        assert_eq!((next_background(50), background_named(50).as_str(), background_named(0).as_str()), (30, "50 %", "Off"));
    }

    #[test]
    fn the_own_place_comes_only_when_there_is_one() {
        let round = |own: bool| {
            let mut at = 0;
            let mut seen = Vec::new();
            loop {
                seen.push(PLACES[at].1);
                at = next_place(at, own);
                if at == 0 {
                    return seen;
                }
            }
        };
        assert_eq!(round(false), ["Lower right", "Lower middle", "Beside map", "Lower left", "Right middle"]);
        assert_eq!(round(true).last(), Some(&"Custom"));
        assert_eq!(round(true).len(), PLACES.len());
        // Taken away by hand while it was there: on from it all the same.
        assert_eq!(next_place(PLACES.len() - 1, false), 0);
    }

    /// Every page is opened by one row, and short enough to be seen whole; no label is on two of them.
    #[test]
    fn the_pages_hold_every_row_once() {
        let mut labels: Vec<String> = Vec::new();
        for (n, (title, _, items)) in PAGES.iter().enumerate() {
            assert!(items.len() <= zrox::menu::VISIBLE_ROWS, "{title}");
            let opened = PAGES.iter().flat_map(|p| p.2).filter(|&&i| i == Item::Open(n)).count();
            assert_eq!(opened, usize::from(n > 0), "{title}");
            labels.extend(rows(n).into_iter().map(|r| r.label));
        }
        // Those of the versions before the pages: keys are kept with these names.
        for old in [
            "Speedometer", "Key panel", "Style", "Units", "Position", "Size", "Hide in first person", "Route in HUD", "Route in world", "Clean screen", "Menu key",
            "High beams", "Hazard lights", "Windows", "Trunk", "Hood", "Lock doors", "Engine",
        ] {
            assert_eq!(labels.iter().filter(|l| *l == old).count(), 1, "{old}");
        }
        let all = labels.len();
        labels.sort();
        labels.dedup();
        assert_eq!(labels.len(), all, "a label on two pages");
        assert_eq!(all, 26);
    }

    /// Fewer rows with the arc on the minimap, and each still does what it says.
    #[test]
    fn with_the_arc_only_the_rows_that_do_something() {
        let of = |page: usize| items_with(page, true).collect::<Vec<_>>();
        assert_eq!(of(1), [Item::Style, Item::Units]);
        assert_eq!(of(2), [Item::FirstPerson, Item::Clean]);
        assert_eq!(of(3), [Item::RouteWorld, Item::Arrows]);
        assert_eq!(of(4).len(), FUNCTIONS.len());
        assert!((0..PAGES.len()).all(|p| items_with(p, false).count() == PAGES[p].2.len()));
    }

    #[test]
    fn a_key_finds_the_page_of_its_row() {
        let of = |label: &str| SpeedoMenu.page_of(label);
        assert_eq!((of("Trunk"), of("Route in HUD"), of("Clean screen"), of("Units")), (Some("Vehicle"), Some("Route"), Some("Visibility"), Some("Look")));
        assert_eq!((of("Speedometer"), of("Vehicle"), of("Nothing")), (None, None, None), "on the first page, or nowhere");
        assert_eq!((item_at(0, 0), item_at(4, 1), item_at(4, 8), item_at(9, 0)), (Some(Item::Speedo), Some(Item::Function(0)), None, None));
    }
}
