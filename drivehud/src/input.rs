//! What DriveHUD reads of the keys and pads, and what it keeps from the game.
//!
//! vodka reads the keyboard with `GetAsyncKeyState`, the mouse with `GetRawInputData` and the pads
//! with `SDL3.dll` (else `XInputGetState`). DriveHUD puts its own functions in vodka.exe's import
//! slots for the first, second and fourth (calling what was there before: another mod's hook or
//! Windows), and in SDL3.dll's own table for SDL's two read functions. While its menu is open the game gets
//! no keys, no mouse and pads at rest; while it is closed, only the keys that run rows, and what
//! was held as the menu closed, are kept from it.
//!
//! Another mod may take the same slots after DriveHUD. One that calls on through what was there is
//! left alone; one that calls Windows itself (ViceX) leaves DriveHUD out, and the game would get the
//! keys DriveHUD's menu is steered with: DriveHUD then goes in front of it (`Through`).
//!
//! DriveHUD itself reads the keys through what was in the slot before (so a menu of another mod
//! that keeps keys from the game keeps them from DriveHUD too), and the pads with XInput and from
//! what SDL answers vodka.
//!
//! larp-more-better reads the same ones; its `XInputGetState` is a delay import (`delay_slot`). Since
//! its v0.9.0 the exe is the game itself, and `larp_runtime.dll` reads them (`reader`).

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

use windows_sys::Win32::System::Memory::{PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::Input::XboxController::{XINPUT_STATE, XInputGetState};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

// XInput's buttons (as the pad bits below).
pub const DPAD_UP: u32 = 0x0001;
pub const DPAD_DOWN: u32 = 0x0002;
pub const DPAD_LEFT: u32 = 0x0004;
pub const DPAD_RIGHT: u32 = 0x0008;
pub const LEFT_THUMB: u32 = 0x0040;
pub const RIGHT_THUMB: u32 = 0x0080;
pub const LEFT_SHOULDER: u32 = 0x0100;
pub const RIGHT_SHOULDER: u32 = 0x0200;
pub const A: u32 = 0x1000;
pub const B: u32 = 0x2000;

/// The game gets no keys, no mouse and pads at rest.
static ALL_KEPT: AtomicBool = AtomicBool::new(false);
/// Keys kept from the game (bit `vk`), and pad buttons.
static KEYS_KEPT: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static PAD_KEPT: AtomicU32 = AtomicU32::new(0);

/// A function of Windows that the port calls by way of DriveHUD.
///
/// DriveHUD may stand in the slot more than once: another mod that goes in after it and calls Windows
/// itself leaves it out, and it then goes in front of that one ([`Through::look`]). Should that mod
/// call on through DriveHUD after all, the call comes back here on the same thread: it then goes on to
/// what was in the slot one time earlier, down to what was there first, and never round and round.
struct Through {
    name: &'static str,
    /// Which one this is (for `DEPTH`).
    index: usize,
    /// What was in the slot each time DriveHUD went in, the first one first, and how many.
    kept: [AtomicUsize; Through::TIMES],
    times: AtomicUsize,
    /// The slot, once DriveHUD is in it.
    slot: AtomicUsize,
    /// Calls that came straight from the port or by way of another mod.
    calls: AtomicU32,
    /// As `look` last saw `calls`, and since when (0: DriveHUD stands in the slot).
    seen: AtomicU32,
    since: AtomicU64,
}

thread_local! {
    /// How many calls of each `Through` this thread is in.
    static DEPTH: [Cell<usize>; 3] = const { [const { Cell::new(0) }; 3] };
}

/// One call of a `Through` that is under way on this thread.
struct Within(usize);

impl Drop for Within {
    fn drop(&mut self) {
        DEPTH.with(|d| d[self.0].set(d[self.0].get() - 1));
    }
}

impl Through {
    /// How often DriveHUD goes into a slot at most.
    const TIMES: usize = 4;
    /// How long the port must have called without DriveHUD hearing of it.
    const LEFT_OUT_MS: u64 = 500;

    const fn new(name: &'static str, index: usize) -> Self {
        Self {
            name,
            index,
            kept: [const { AtomicUsize::new(0) }; Self::TIMES],
            times: AtomicUsize::new(0),
            slot: AtomicUsize::new(0),
            calls: AtomicU32::new(0),
            seen: AtomicU32::new(0),
            since: AtomicU64::new(0),
        }
    }

    /// How deep this thread is in this function already.
    fn depth(&self) -> usize {
        DEPTH.with(|d| d[self.index].get())
    }

    /// A call has come to DriveHUD's detour. One that DriveHUD made itself, by way of another mod, does
    /// not count: it says nothing about where the port's calls go.
    fn heard(&self) {
        if self.depth() == 0 {
            self.calls.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Where a call goes on to from here (0: DriveHUD is not in yet), and the mark to hold meanwhile.
    fn on(&self) -> (usize, Within) {
        let depth = self.depth();
        let times = self.times.load(Ordering::Acquire);
        DEPTH.with(|d| d[self.index].set(depth + 1));
        (self.kept[times.saturating_sub(1 + depth)].load(Ordering::Acquire), Within(self.index))
    }

    /// Puts `detour` in `slot`; whether it is in.
    ///
    /// # Safety
    /// `slot` is a mapped module's, and stays; `detour` has its function's signature.
    unsafe fn put(&self, slot: *mut usize, detour: usize) -> bool {
        let times = self.times.load(Ordering::Acquire);
        if times == Self::TIMES {
            return false;
        }
        // SAFETY: the caller's slot.
        let done = unsafe { swap_slot(slot, detour, |before| {
            self.kept[times].store(before, Ordering::Release);
            self.times.store(times + 1, Ordering::Release);
        }) };
        if done.is_none() {
            return false;
        }
        self.since.store(0, Ordering::Relaxed);
        self.slot.store(slot as usize, Ordering::Release);
        true
    }

    /// Looks whether calls still come here, at `now` (ms), and goes in front of another function that
    /// leaves DriveHUD out. Called at each poll.
    fn look(&self, detour: usize, now: u64) {
        let slot = self.slot.load(Ordering::Acquire);
        if slot == 0 {
            return;
        }
        // SAFETY: a slot DriveHUD is in, of a module that stays.
        let there = unsafe { AtomicUsize::from_ptr(slot as *mut usize) }.load(Ordering::Acquire);
        if there == detour {
            self.since.store(0, Ordering::Relaxed);
            return;
        }
        let calls = self.calls.load(Ordering::Relaxed);
        let since = self.since.load(Ordering::Relaxed);
        if since == 0 || calls != self.seen.load(Ordering::Relaxed) {
            self.seen.store(calls, Ordering::Relaxed);
            self.since.store(now.max(1), Ordering::Relaxed);
            return;
        }
        if now.saturating_sub(since) < Self::LEFT_OUT_MS {
            return;
        }
        // SAFETY: as above.
        if unsafe { self.put(slot as *mut usize, detour) } {
            crate::log!("input: another mod took {} and left DriveHUD out: DriveHUD goes in front of it", self.name);
        }
    }
}

static GET_ASYNC: Through = Through::new("GetAsyncKeyState", 0);
static GET_RAW: Through = Through::new("GetRawInputData", 1);
static XINPUT_GET: Through = Through::new("XInputGetState", 2);
/// What SDL's functions were before ours.
static SDL_BUTTON: AtomicUsize = AtomicUsize::new(0);
static SDL_AXIS: AtomicUsize = AtomicUsize::new(0);

/// What SDL last answered vodka: per button, the time (ms since start) it was last held; the left
/// stick's up-down and when.
static SDL_HELD_AT: [AtomicU64; 16] = [const { AtomicU64::new(0) }; 16];
static SDL_LEFT_Y: AtomicI32 = AtomicI32::new(0);
static SDL_LEFT_Y_AT: AtomicU64 = AtomicU64::new(0);

fn ms() -> u64 {
    static FROM: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    FROM.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

/// Sets what the game is not to get: everything (`all`), or the keys in `keys` and the pad
/// buttons in `pad`.
pub fn keep(all: bool, keys: &[u8], pad: u32) {
    let mut bits = [0u64; 4];
    for &vk in keys {
        bits[vk as usize / 64] |= 1 << (vk % 64);
    }
    for (i, b) in bits.iter().enumerate() {
        KEYS_KEPT[i].store(*b, Ordering::Relaxed);
    }
    PAD_KEPT.store(pad, Ordering::Relaxed);
    ALL_KEPT.store(all, Ordering::Release);
}

fn key_kept(vk: i32) -> bool {
    if ALL_KEPT.load(Ordering::Acquire) {
        return true;
    }
    let vk = (vk & 0xFF) as usize;
    KEYS_KEPT[vk / 64].load(Ordering::Relaxed) & (1 << (vk % 64)) != 0
}

// ---- The detours ---------------------------------------------------------------------------

unsafe extern "system" fn get_async_key_state(vk: i32) -> i16 {
    GET_ASYNC.heard();
    // What DriveHUD itself asked for came round again through another mod: that is not the game.
    if GET_ASYNC.depth() == 0 && key_kept(vk) {
        return 0;
    }
    below_key(vk)
}

/// A key as what was in vodka's slot before ours says.
fn below_key(vk: i32) -> i16 {
    let (f, _within) = GET_ASYNC.on();
    if f == 0 {
        // SAFETY: a plain query.
        return unsafe { GetAsyncKeyState(vk) };
    }
    // SAFETY: the function that was in the slot, with its signature.
    unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(i32) -> i16>(f)(vk) }
}

unsafe extern "system" fn get_raw_input_data(h: *mut c_void, command: u32, data: *mut c_void, size: *mut u32, header: u32) -> u32 {
    GET_RAW.heard();
    let (f, _within) = GET_RAW.on();
    // SAFETY: the function that was in the slot, with what it was given.
    let r = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(*mut c_void, u32, *mut c_void, *mut u32, u32) -> u32>(f)(h, command, data, size, header) };
    const RID_INPUT: u32 = 0x1000_0003;
    if ALL_KEPT.load(Ordering::Acquire) && command == RID_INPUT && !data.is_null() && r != u32::MAX && r as usize >= 48 {
        // RAWINPUTHEADER (24 bytes: type, size, device, wParam), then RAWMOUSE: flags (2), 2 of
        // padding, button flags (2), button data (2), raw buttons (4), x (4), y (4).
        // SAFETY: a filled RAWINPUT of at least that size.
        unsafe {
            let b = data.cast::<u8>();
            if b.cast::<u32>().read_unaligned() == 0 {
                b.add(28).cast::<u16>().write_unaligned(0);
                b.add(30).cast::<u16>().write_unaligned(0);
                b.add(32).cast::<u32>().write_unaligned(0);
                b.add(36).cast::<i32>().write_unaligned(0);
                b.add(40).cast::<i32>().write_unaligned(0);
            }
        }
    }
    r
}

unsafe extern "system" fn xinput_get_state(slot: u32, state: *mut XINPUT_STATE) -> u32 {
    XINPUT_GET.heard();
    let (f, _within) = XINPUT_GET.on();
    // SAFETY: as above.
    let r = unsafe { std::mem::transmute::<usize, unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32>(f)(slot, state) };
    if r == 0 && !state.is_null() {
        // SAFETY: filled by the call.
        let pad = unsafe { &mut (*state).Gamepad };
        if ALL_KEPT.load(Ordering::Acquire) {
            *pad = unsafe { std::mem::zeroed() };
        } else {
            pad.wButtons &= !(PAD_KEPT.load(Ordering::Relaxed) as u16);
        }
    }
    r
}

/// SDL's gamepad buttons as XInput's.
const SDL_BUTTONS: [u32; 15] = [A, B, 0x4000, 0x8000, 0x0020, 0, 0x0010, LEFT_THUMB, RIGHT_THUMB, LEFT_SHOULDER, RIGHT_SHOULDER, DPAD_UP, DPAD_DOWN, DPAD_LEFT, DPAD_RIGHT];

unsafe extern "C" fn sdl_button(pad: *mut c_void, button: i32) -> bool {
    // SAFETY: as above.
    let held = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut c_void, i32) -> bool>(SDL_BUTTON.load(Ordering::Acquire))(pad, button) };
    let Some(&bit) = usize::try_from(button).ok().and_then(|b| SDL_BUTTONS.get(b)) else { return held };
    if held {
        SDL_HELD_AT[button as usize].store(ms(), Ordering::Relaxed);
    }
    if ALL_KEPT.load(Ordering::Acquire) || bit & PAD_KEPT.load(Ordering::Relaxed) != 0 {
        return false;
    }
    held
}

unsafe extern "C" fn sdl_axis(pad: *mut c_void, axis: i32) -> i16 {
    // SAFETY: as above.
    let v = unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut c_void, i32) -> i16>(SDL_AXIS.load(Ordering::Acquire))(pad, axis) };
    if axis == 1 && (v.unsigned_abs() > 8000 || SDL_LEFT_Y.load(Ordering::Relaxed).unsigned_abs() <= 8000) {
        // SDL's up-down is down positive; XInput's up positive.
        SDL_LEFT_Y.store(-i32::from(v), Ordering::Relaxed);
        SDL_LEFT_Y_AT.store(ms(), Ordering::Relaxed);
    }
    if ALL_KEPT.load(Ordering::Acquire) {
        return 0;
    }
    v
}

// ---- Putting them in -----------------------------------------------------------------------

/// Puts `detour` in `slot`; `keep` gets what was there before the slot changes, and it is returned.
unsafe fn swap_slot(slot: *mut usize, detour: usize, keep: impl Fn(usize)) -> Option<usize> {
    // SAFETY: the caller's slot is one of a mapped module's, and stays.
    unsafe {
        let mut old: PAGE_PROTECTION_FLAGS = 0;
        if VirtualProtect(slot.cast(), 8, PAGE_READWRITE, &mut old) == 0 {
            return None;
        }
        // Another mod may write the slot at the same moment: what was there is kept first, and the
        // slot changed only if it still holds that.
        let at = AtomicUsize::from_ptr(slot);
        let mut before = at.load(Ordering::Acquire);
        loop {
            keep(before);
            match at.compare_exchange(before, detour, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => break,
                Err(now) => before = now,
            }
        }
        let mut was = 0;
        VirtualProtect(slot.cast(), 8, old, &mut was);
        Some(before)
    }
}

/// The slot of `function` from `dll` in the *delay* imports of the module at `base`: Windows'
/// loader does not fill those, the module's own code does at its first call of the function, and
/// until then they point into the module itself.
unsafe fn delay_slot(base: usize, dll: &str, function: &str) -> Option<*mut usize> {
    // SAFETY: as `patch_import`.
    unsafe {
        let rd32 = |at: usize| (at as *const u32).read_unaligned();
        if (base as *const u16).read_unaligned() != 0x5A4D {
            return None;
        }
        let nt = base + rd32(base + 0x3C) as usize;
        if rd32(nt) != 0x4550 {
            return None;
        }
        // Data directory 13; each entry is 32 bytes, its offsets from the base (attribute 1).
        let table = rd32(nt + 24 + 0x70 + 13 * 8) as usize;
        if table == 0 {
            return None;
        }
        let mut desc = base + table;
        while rd32(desc + 4) != 0 {
            let dll_name = std::ffi::CStr::from_ptr((base + rd32(desc + 4) as usize) as *const std::ffi::c_char).to_string_lossy();
            if rd32(desc) & 1 != 0 && dll_name.eq_ignore_ascii_case(dll) {
                let (slots, names) = (base + rd32(desc + 12) as usize, base + rd32(desc + 16) as usize);
                for i in 0.. {
                    let thunk = ((names + 8 * i) as *const u64).read_unaligned();
                    if thunk == 0 {
                        break;
                    }
                    if thunk & (1 << 63) == 0 && std::ffi::CStr::from_ptr((base + thunk as usize + 2) as *const std::ffi::c_char).to_bytes() == function.as_bytes() {
                        return Some((slots + 8 * i) as *mut usize);
                    }
                }
            }
            desc += 32;
        }
        None
    }
}

/// Whether `at` is inside the module at `base`.
unsafe fn inside(base: usize, at: usize) -> bool {
    // SAFETY: a mapped module's headers.
    let size = unsafe { ((base + ((base + 0x3C) as *const u32).read_unaligned() as usize + 24 + 56) as *const u32).read_unaligned() } as usize;
    (base..base + size).contains(&at)
}

/// The import slot of `function` from `dll` of the module at `base`. `None` if the module does not
/// import it by name.
unsafe fn import_slot(base: usize, dll: &str, function: &str) -> Option<*mut usize> {
    // SAFETY: the caller's module is mapped; every offset is read inside its headers' bounds as
    // the loader wrote them.
    unsafe {
        let rd32 = |at: usize| (at as *const u32).read_unaligned();
        if (base as *const u16).read_unaligned() != 0x5A4D {
            return None;
        }
        let nt = base + rd32(base + 0x3C) as usize;
        if rd32(nt) != 0x4550 {
            return None;
        }
        // The optional header's import directory (PE32+: data directory 1 at +0x78 + 8).
        let opt = nt + 24;
        let imports = rd32(opt + 0x78) as usize;
        if imports == 0 {
            return None;
        }
        let mut desc = base + imports;
        loop {
            let names = rd32(desc) as usize;
            let name = rd32(desc + 12) as usize;
            let slots = rd32(desc + 16) as usize;
            if name == 0 && slots == 0 {
                return None;
            }
            let dll_name = std::ffi::CStr::from_ptr((base + name) as *const std::ffi::c_char).to_string_lossy();
            if dll_name.eq_ignore_ascii_case(dll) && names != 0 {
                let mut i = 0;
                loop {
                    let thunk = ((base + names + 8 * i) as *const u64).read_unaligned();
                    if thunk == 0 {
                        break;
                    }
                    if thunk & (1 << 63) == 0 {
                        let f = std::ffi::CStr::from_ptr((base + thunk as usize + 2) as *const std::ffi::c_char);
                        if f.to_bytes() == function.as_bytes() {
                            return Some((base + slots + 8 * i) as *mut usize);
                        }
                    }
                    i += 1;
                }
            }
            desc += 20;
        }
    }
}

/// The library that reads the keys, the mouse and the pads where the exe is the game itself
/// (larp-more-better v0.9.0 and later).
pub const RUNTIME: &str = "larp_runtime.dll";

/// The module of the port that reads the keys, the mouse and the pads, and its name for the log.
fn reader() -> (usize, String) {
    let wide: Vec<u16> = RUNTIME.encode_utf16().chain([0]).collect();
    // SAFETY: plain queries. The port loads its library before the mods and never lets it go.
    let (runtime, exe) = unsafe { (GetModuleHandleW(wide.as_ptr()) as usize, GetModuleHandleW(std::ptr::null()) as usize) };
    if runtime != 0 {
        return (runtime, RUNTIME.into());
    }
    (exe, std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "the port".into()))
}

/// Puts DriveHUD's functions in the import slots of the port's module that reads the input. Once.
pub fn start() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| {
        let (exe, name) = reader();
        let put = |dll: &str, f: &str, detour: usize, through: &Through| {
            // SAFETY: the module is mapped; the detour has the function's signature.
            match unsafe { import_slot(exe, dll, f) } {
                None => crate::log!("input: {name} does not import {f} from {dll}"),
                // SAFETY: as above.
                Some(slot) if unsafe { through.put(slot, detour) } => crate::log!("input: {f} of {name} goes through DriveHUD"),
                Some(_) => crate::log!("input: {f}'s slot in {name} could not be changed"),
            }
        };
        put("user32.dll", "GetAsyncKeyState", get_async_key_state as *const () as usize, &GET_ASYNC);
        put("user32.dll", "GetRawInputData", get_raw_input_data as *const () as usize, &GET_RAW);
        // SAFETY: as above.
        if let Some(slot) = unsafe { delay_slot(exe, "xinput1_4.dll", "XInputGetState") } {
            crate::log!("input: {name} finds XInputGetState at its first use of it: DriveHUD waits for that");
            XINPUT_LATE.store(slot as usize, Ordering::Release);
        } else {
            put("xinput1_4.dll", "XInputGetState", xinput_get_state as *const () as usize, &XINPUT_GET);
        }
    });
}

/// The port's delay-import slot of `XInputGetState` while it is still to be changed (larp-more-better;
/// changed before the port's first call, the port's own code would write over it).
static XINPUT_LATE: AtomicUsize = AtomicUsize::new(0);

/// Puts DriveHUD's function in that slot once the port has filled it. Called at each poll.
pub fn hook_xinput_late() {
    let slot = XINPUT_LATE.load(Ordering::Acquire);
    if slot == 0 {
        return;
    }
    // SAFETY: a slot of the port's own module (`delay_slot`).
    unsafe {
        if inside(reader().0, (*(slot as *const AtomicUsize)).load(Ordering::Acquire)) {
            return;
        }
        XINPUT_LATE.store(0, Ordering::Release);
        if XINPUT_GET.put(slot as *mut usize, xinput_get_state as *const () as usize) {
            crate::log!("input: XInputGetState goes through DriveHUD");
        } else {
            crate::log!("input: XInputGetState's slot could not be changed");
        }
    }
}

/// Looks whether the port's reading still comes by DriveHUD (`Through::look`). Called at each poll.
pub fn look_again() {
    let now = ms();
    GET_ASYNC.look(get_async_key_state as *const () as usize, now);
    GET_RAW.look(get_raw_input_data as *const () as usize, now);
    XINPUT_GET.look(xinput_get_state as *const () as usize, now);
}

/// The cell of SDL's own table that its exported function at `at` jumps through: `jmp [rip+..]`, with
/// or without the prefix a compiler gives a tail call.
unsafe fn sdl_cell(at: usize) -> Option<*mut usize> {
    // SAFETY: an exported function of a loaded module.
    let b = unsafe { std::slice::from_raw_parts(at as *const u8, 7) };
    let skip = usize::from(b[0] == 0x48);
    if b[skip..skip + 2] != [0xFF, 0x25] {
        return None;
    }
    let off = i32::from_le_bytes(b[skip + 2..skip + 6].try_into().unwrap());
    let cell = (at + skip + 6).wrapping_add_signed(off as isize);
    cell.is_multiple_of(8).then_some(cell as *mut usize)
}

/// Puts `detour` in front of SDL's exported function at `at`, in the module at `sdl`. In SDL's table
/// where that still leads to SDL's own function: the exported function's code stays SDL's then, by
/// which other mods find the table (ViceX, to keep its menu's buttons from the game). Else in its code:
/// a mod that is in the table already may put itself in there again and again, and the two would call
/// each other without end.
unsafe fn hook_sdl_function(sdl: usize, at: usize, detour: usize, keep: &AtomicUsize) -> Result<&'static str, String> {
    // SAFETY: SDL's module and function, as the caller says.
    unsafe {
        if let Some(cell) = sdl_cell(at)
            && inside(sdl, cell as usize)
        {
            let own = AtomicUsize::from_ptr(cell).load(Ordering::Acquire);
            if inside(sdl, own) {
                let mut old: PAGE_PROTECTION_FLAGS = 0;
                if VirtualProtect(cell.cast(), 8, PAGE_READWRITE, &mut old) != 0 {
                    keep.store(own, Ordering::Release);
                    let done = AtomicUsize::from_ptr(cell).compare_exchange(own, detour, Ordering::AcqRel, Ordering::Acquire);
                    let mut was = 0;
                    VirtualProtect(cell.cast(), 8, old, &mut was);
                    if done.is_ok() {
                        return Ok("in SDL's table");
                    }
                }
            }
        }
        crate::hooks::hook(at as *mut c_void, detour as *mut c_void, keep).map(|()| "in its code")
    }
}

/// Hooks SDL's two read functions once SDL3.dll is loaded (vodka loads it when the game first asks
/// for input). Called at each poll until done.
pub fn hook_sdl() {
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.load(Ordering::Relaxed) {
        return;
    }
    let name: Vec<u16> = "SDL3.dll\0".encode_utf16().collect();
    // SAFETY: a plain query.
    let sdl = unsafe { GetModuleHandleW(name.as_ptr()) };
    if sdl.is_null() {
        return;
    }
    DONE.store(true, Ordering::Relaxed);
    // SDL fills its table at the first call of any of its functions, and would write over what
    // stands there by then: one that only tells the version, first.
    // SAFETY: SDL's own function, `int SDL_GetVersion(void)`, for any thread at any time.
    unsafe {
        if let Some(version) = GetProcAddress(sdl, c"SDL_GetVersion".as_ptr().cast()) {
            std::mem::transmute::<unsafe extern "system" fn() -> isize, unsafe extern "C" fn() -> i32>(version)();
        }
    }
    for (f, detour, keep) in [(c"SDL_GetGamepadButton", sdl_button as *const () as usize, &SDL_BUTTON), (c"SDL_GetGamepadAxis", sdl_axis as *const () as usize, &SDL_AXIS)] {
        // SAFETY: a loaded module and a terminated name.
        let Some(at) = (unsafe { GetProcAddress(sdl, f.as_ptr().cast()) }) else {
            crate::log!("input: SDL3.dll has no {}", f.to_string_lossy());
            continue;
        };
        // SAFETY: SDL's own function, and ours has its signature.
        match unsafe { hook_sdl_function(sdl as usize, at as usize, detour, keep) } {
            Ok(how) => crate::log!("input: {} hooked {how}", f.to_string_lossy()),
            Err(e) => crate::log!("input: {} not hooked: {e}", f.to_string_lossy()),
        }
    }
}

// ---- Reading -------------------------------------------------------------------------------

/// Whether a window of this process has the keyboard.
pub fn focused() -> bool {
    // SAFETY: plain queries.
    unsafe {
        let w = GetForegroundWindow();
        if w.is_null() {
            return false;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(w, &mut pid);
        pid == std::process::id()
    }
}

/// The keys held now (none without focus), as vodka reads them: left and right modifiers, no
/// mouse buttons.
pub fn keys() -> Vec<u8> {
    if !focused() {
        return Vec::new();
    }
    (0x08..=0xFE_u8).filter(|vk| !(0x10..=0x12).contains(vk)).filter(|&vk| below_key(i32::from(vk)) < 0).collect()
}

/// Whether SDL answered that less than 60 ms ago (0: it never did, also in the first moments).
fn lately(at: &AtomicU64, now: u64) -> bool {
    let at = at.load(Ordering::Relaxed);
    at != 0 && now.saturating_sub(at) < 60
}

/// The pads' buttons held now (XInput's bits, all pads together) and the left stick's up-down
/// (-1 to 1, up positive) of the one pushed furthest.
pub fn pad() -> (u32, f32) {
    let mut buttons = 0u32;
    let mut y = 0i32;
    for slot in 0..4 {
        let mut s: XINPUT_STATE = unsafe { std::mem::zeroed() };
        // SAFETY: ours to fill.
        if unsafe { XInputGetState(slot, &mut s) } == 0 {
            buttons |= u32::from(s.Gamepad.wButtons);
            let ly = i32::from(s.Gamepad.sThumbLY);
            if ly.abs() > y.abs() {
                y = ly;
            }
        }
    }
    // What SDL answered vodka in the last 60 ms (a DualSense, which XInput does not list).
    let now = ms();
    for (i, at) in SDL_HELD_AT.iter().enumerate() {
        if i < SDL_BUTTONS.len() && lately(at, now) {
            buttons |= SDL_BUTTONS[i];
        }
    }
    if lately(&SDL_LEFT_Y_AT, now) {
        let sy = SDL_LEFT_Y.load(Ordering::Relaxed);
        if sy.abs() > y.abs() {
            y = sy;
        }
    }
    (buttons, (y as f32 / 32767.0).clamp(-1.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is kept is one for the whole program: one test at a time.
    static KEEPING: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn nothing_is_held_in_the_first_moments() {
        assert!(!lately(&AtomicU64::new(0), 0) && !lately(&AtomicU64::new(0), 30));
        assert!(lately(&AtomicU64::new(1), 30) && !lately(&AtomicU64::new(1), 61));
    }

    #[test]
    fn kept_keys_are_kept() {
        let _one = KEEPING.lock().unwrap_or_else(|e| e.into_inner());
        keep(false, &[b'1', 0x72, 0xFE], 0);
        assert!(key_kept(i32::from(b'1')) && key_kept(0x72) && key_kept(0xFE));
        assert!(!key_kept(i32::from(b'2')) && !key_kept(0x71));
        keep(true, &[], 0);
        assert!(key_kept(0x41));
        keep(false, &[], 0);
        assert!(!key_kept(0x41));
    }

    /// A made-up pad: A, B and d-pad down held, the left stick up.
    unsafe extern "system" fn made_up_pad(slot: u32, state: *mut XINPUT_STATE) -> u32 {
        if slot != 0 {
            return 1167;
        }
        // SAFETY: the test's own.
        unsafe {
            (*state).Gamepad.wButtons = (A | B | DPAD_DOWN) as u16;
            (*state).Gamepad.sThumbLY = 32767;
        }
        0
    }
    unsafe extern "C" fn made_up_button(_: *mut c_void, button: i32) -> bool {
        button == 1 || button == 12
    }
    unsafe extern "C" fn made_up_axis(_: *mut c_void, axis: i32) -> i16 {
        if axis == 1 { -32768 } else { 0 }
    }

    #[test]
    fn a_pad_is_kept_from_the_game_and_read_all_the_same() {
        let _one = KEEPING.lock().unwrap_or_else(|e| e.into_inner());
        let mut slot = made_up_pad as *const () as usize;
        // SAFETY: the test's own slot.
        assert!(unsafe { XINPUT_GET.put(&mut slot, xinput_get_state as *const () as usize) } && slot == xinput_get_state as *const () as usize);
        XINPUT_GET.slot.store(0, Ordering::Release);
        SDL_BUTTON.store(made_up_button as *const () as usize, Ordering::Release);
        SDL_AXIS.store(made_up_axis as *const () as usize, Ordering::Release);
        let game = |slot| {
            // SAFETY: plain data; the detours call the functions above.
            let mut s: XINPUT_STATE = unsafe { std::mem::zeroed() };
            let r = unsafe { xinput_get_state(slot, &mut s) };
            (r, u32::from(s.Gamepad.wButtons), s.Gamepad.sThumbLY)
        };
        let null = std::ptr::null_mut();
        // The menu closed: all of it reaches the game.
        keep(false, &[], 0);
        assert_eq!(game(0), (0, A | B | DPAD_DOWN, 32767));
        assert_eq!(game(1).0, 1167, "no pad there");
        // SAFETY: the detours take any pointer here.
        unsafe {
            assert!(sdl_button(null, 1) && sdl_button(null, 12) && !sdl_button(null, 0) && !sdl_button(null, 99));
            assert_eq!(sdl_axis(null, 1), -32768);
        }
        // One button kept: only that one.
        keep(false, &[], DPAD_DOWN);
        assert_eq!(game(0), (0, A | B, 32767));
        assert!(unsafe { sdl_button(null, 1) && !sdl_button(null, 12) });
        // The menu open: a pad at rest, and DriveHUD reads what is held.
        keep(true, &[], 0);
        assert_eq!(game(0), (0, 0, 0));
        assert!(unsafe { !sdl_button(null, 1) && !sdl_button(null, 12) && sdl_axis(null, 1) == 0 });
        let (buttons, up) = pad();
        assert!(buttons & (B | DPAD_DOWN) == B | DPAD_DOWN && up == 1.0, "{buttons:#x} {up}");
        keep(false, &[], 0);
    }

    /// A made-up module: its delay imports have `XInputGetState` second.
    #[test]
    fn a_late_import_is_found_and_waited_for() {
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let mut p = Box::new(Page([0; 4096]));
        let mut put = |at: usize, b: &[u8]| p.0[at..at + b.len()].copy_from_slice(b);
        put(0, &0x5A4Du16.to_le_bytes());
        put(0x3C, &0x80u32.to_le_bytes());
        put(0x80, &0x4550u32.to_le_bytes());
        put(0x80 + 24 + 56, &4096u32.to_le_bytes());
        put(0x80 + 24 + 0x70 + 13 * 8, &0x400u32.to_le_bytes());
        for (i, v) in [1u32, 0x500, 0, 0x600, 0x700].iter().enumerate() {
            put(0x400 + 4 * i, &v.to_le_bytes());
        }
        put(0x500, b"XINPUT1_4.dll\0");
        put(0x700, &0x800u64.to_le_bytes());
        put(0x708, &0x820u64.to_le_bytes());
        put(0x802, b"XInputSetState\0");
        put(0x822, b"XInputGetState\0");
        let base = p.0.as_ptr() as usize;
        // SAFETY: the page above is laid out as a module's.
        unsafe {
            assert_eq!(delay_slot(base, "xinput1_4.dll", "XInputGetState"), Some((base + 0x608) as *mut usize));
            assert_eq!(delay_slot(base, "xinput1_4.dll", "XInputEnable"), None);
            assert_eq!(delay_slot(base, "user32.dll", "XInputGetState"), None);
            assert!(inside(base, base + 0x900) && !inside(base, base + 4096) && !inside(base, 0x1234));
            let kept = AtomicUsize::new(0);
            let slot = (base + 0x608) as *mut usize;
            *slot = 0x7777;
            assert_eq!(swap_slot(slot, 0x1234, |v| kept.store(v, Ordering::Relaxed)), Some(0x7777));
            assert_eq!((*slot, kept.load(Ordering::Relaxed)), (0x1234, 0x7777));
        }
    }

    #[test]
    fn our_own_imports_are_found() {
        // The test executable imports from kernel32 by name: a slot is found and put back.
        // The other tests call it meanwhile: what stands in the slot for a moment hands them on.
        static KEEP: AtomicUsize = AtomicUsize::new(0);
        extern "system" fn hands_on() -> u32 {
            // SAFETY: the function that was in the slot, kept before the slot changed.
            unsafe { std::mem::transmute::<usize, extern "system" fn() -> u32>(KEEP.load(Ordering::Acquire))() }
        }
        // SAFETY: our own executable.
        let exe = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        // SAFETY: as above; the slot gets its own value back at once.
        let slot = unsafe { import_slot(exe, "kernel32.dll", "GetCurrentProcessId") };
        if let Some(slot) = slot {
            // SAFETY: as above.
            let b = unsafe { swap_slot(slot, hands_on as *const () as usize, |v| KEEP.store(v, Ordering::Release)) }.unwrap();
            assert_eq!(KEEP.load(Ordering::Relaxed), b, "kept before the slot changed");
            let again = unsafe { swap_slot(slot, b, |_| {}) };
            assert_eq!(again, Some(hands_on as *const () as usize));
        }
        assert_eq!(unsafe { import_slot(exe, "nothere.dll", "Nothing") }, None);
    }

    // ---- Another mod in the same slot --------------------------------------------------------

    /// The port's slot in these tests, what DriveHUD's function does in them (a key it keeps gives 0),
    /// and the others.
    static PORT: AtomicUsize = AtomicUsize::new(0);
    static OURS: Through = Through::new("Test", 0);
    static OTHER_BEFORE: AtomicUsize = AtomicUsize::new(0);
    type Read = unsafe extern "system" fn(i32) -> i16;

    unsafe extern "system" fn windows(vk: i32) -> i16 {
        vk as i16
    }
    unsafe extern "system" fn ours(vk: i32) -> i16 {
        OURS.heard();
        if OURS.depth() == 0 && vk == 7 {
            return 0;
        }
        we_read(vk)
    }
    /// As DriveHUD reads the keys for itself, at each poll.
    fn we_read(vk: i32) -> i16 {
        let (f, _within) = OURS.on();
        assert!(OURS.depth() < 10, "round and round");
        // SAFETY: the functions of these tests.
        unsafe { std::mem::transmute::<usize, Read>(f)(vk) }
    }
    /// As ViceX: Windows itself, whatever was there; keeps key 5.
    unsafe extern "system" fn leaves_out(vk: i32) -> i16 {
        // SAFETY: as above.
        if vk == 5 { 0 } else { unsafe { windows(vk) } }
    }
    /// As most mods: what was there; keeps key 6.
    unsafe extern "system" fn calls_on(vk: i32) -> i16 {
        // SAFETY: as above.
        if vk == 6 { 0 } else { unsafe { std::mem::transmute::<usize, Read>(OTHER_BEFORE.load(Ordering::Acquire))(vk) } }
    }
    fn port_reads(vk: i32) -> i16 {
        // SAFETY: as above.
        unsafe { std::mem::transmute::<usize, Read>(PORT.load(Ordering::Acquire))(vk) }
    }

    #[test]
    fn another_mod_in_the_same_slot() {
        let me = ours as *const () as usize;
        PORT.store(windows as *const () as usize, Ordering::Release);
        // SAFETY: the tests' own slot.
        assert!(unsafe { OURS.put(PORT.as_ptr(), me) });
        assert_eq!((port_reads(7), port_reads(5), port_reads(6)), (0, 5, 6));
        OURS.look(me, 1000);
        assert_eq!(OURS.since.load(Ordering::Relaxed), 0, "in the slot: nothing to look at");

        // One that calls on: the calls still come here, however long it takes.
        OTHER_BEFORE.store(PORT.swap(calls_on as *const () as usize, Ordering::AcqRel), Ordering::Release);
        for t in 0..100 {
            assert_eq!((port_reads(7), port_reads(5), port_reads(6)), (0, 5, 0));
            OURS.look(me, 1000 + 100 * t);
        }
        assert_eq!(PORT.load(Ordering::Relaxed), calls_on as *const () as usize, "left alone");

        // The port reads nothing for a while (its window is behind): DriveHUD goes in front though
        // that one calls on. Nothing goes round and round, and each still keeps its key.
        OURS.look(me, 11_000);
        OURS.look(me, 11_399);
        assert_ne!(PORT.load(Ordering::Relaxed), me, "not at once");
        OURS.look(me, 11_400);
        assert_eq!(PORT.load(Ordering::Relaxed), me);
        assert_eq!((port_reads(7), port_reads(5), port_reads(6), port_reads(8)), (0, 5, 0, 8));

        // One that leaves DriveHUD out: DriveHUD goes in front of it.
        PORT.store(leaves_out as *const () as usize, Ordering::Release);
        assert_eq!(port_reads(7), 7, "the game gets what DriveHUD keeps");
        for t in 0..10 {
            port_reads(7);
            // DriveHUD's own reading goes on meanwhile: that is not the port's.
            assert_eq!(we_read(7), 7);
            OURS.look(me, 30_000 + 100 * t);
        }
        assert_eq!(PORT.load(Ordering::Relaxed), me);
        assert_eq!((port_reads(7), port_reads(5), port_reads(8)), (0, 0, 8));

        // Not for ever: two that both want to be in front would go on.
        for round in 0..5u64 {
            PORT.store(leaves_out as *const () as usize, Ordering::Release);
            for t in 0..10 {
                OURS.look(me, 40_000 + 2000 * round + 100 * t);
            }
        }
        assert_eq!(OURS.times.load(Ordering::Relaxed), Through::TIMES);
        assert_eq!(PORT.load(Ordering::Relaxed), leaves_out as *const () as usize);
        assert_eq!(OURS.depth(), 0);
    }

    /// The SDL3.dll of the larp-more-better here (or `DRIVEHUD_SDL`): hooked in its table, its code as it
    /// was; where another mod is in the table already, in its code.
    #[test]
    fn sdls_code_stays_sdls() {
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
        let path = std::env::var("DRIVEHUD_SDL").unwrap_or_else(|_| r"SDL3.dll".into());
        if !std::path::Path::new(&path).exists() {
            println!("no SDL3.dll: skipped");
            return;
        }
        static BUTTON: AtomicUsize = AtomicUsize::new(0);
        static AXIS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn button(pad: *mut c_void, b: i32) -> bool {
            // SAFETY: SDL's own.
            b == 3 || unsafe { std::mem::transmute::<usize, unsafe extern "C" fn(*mut c_void, i32) -> bool>(BUTTON.load(Ordering::Acquire))(pad, b) }
        }
        unsafe extern "C" fn axis(_: *mut c_void, _: i32) -> i16 {
            77
        }
        let wide: Vec<u16> = path.encode_utf16().chain([0]).collect();
        // SAFETY: SDL's library; its functions take a null pad (and say no).
        unsafe {
            let sdl = LoadLibraryW(wide.as_ptr());
            assert!(!sdl.is_null());
            let of = |n: &std::ffi::CStr| GetProcAddress(sdl, n.as_ptr().cast()).unwrap() as usize;
            let version: unsafe extern "C" fn() -> i32 = std::mem::transmute(of(c"SDL_GetVersion"));
            assert!(version() > 3_000_000);
            let (b_at, a_at) = (of(c"SDL_GetGamepadButton"), of(c"SDL_GetGamepadAxis"));
            let code = |at: usize| std::slice::from_raw_parts(at as *const u8, 16).to_vec();
            let (b_code, a_code) = (code(b_at), code(a_at));
            let b: unsafe extern "C" fn(*mut c_void, i32) -> bool = std::mem::transmute(b_at);
            let a: unsafe extern "C" fn(*mut c_void, i32) -> i16 = std::mem::transmute(a_at);
            assert_eq!(hook_sdl_function(sdl as usize, b_at, button as *const () as usize, &BUTTON), Ok("in SDL's table"));
            assert_eq!(code(b_at), b_code);
            assert!(b(std::ptr::null_mut(), 3) && !b(std::ptr::null_mut(), 2));
            // The table's cell for the axes holds another mod's function by now.
            let cell = sdl_cell(a_at).unwrap();
            unsafe extern "C" fn theirs(_: *mut c_void, _: i32) -> i16 {
                5
            }
            assert!(swap_slot(cell, theirs as *const () as usize, |_| {}).is_some());
            assert_eq!(a(std::ptr::null_mut(), 0), 5);
            assert_eq!(hook_sdl_function(sdl as usize, a_at, axis as *const () as usize, &AXIS), Ok("in its code"));
            assert_ne!(code(a_at), a_code);
            assert_eq!(a(std::ptr::null_mut(), 0), 77);
            let on: unsafe extern "C" fn(*mut c_void, i32) -> i16 = std::mem::transmute(AXIS.load(Ordering::Acquire));
            assert_eq!(on(std::ptr::null_mut(), 0), 5, "and on to the other mod's");
        }
    }
}
