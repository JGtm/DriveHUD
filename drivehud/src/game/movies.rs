//! The call in the game's job that moves one scene of its interface on (`UI_SCENE_JOB`,
//! game+0x2A810D0), aimed at the mod: there, and only there, the mod may ask the HUD's movies what they
//! show (2026-12-29, issue 22; zrox `scaleform::movie_job`). The mod calls the game's function first.
//!
//! As with the pad-input job (`patch`) the job's start stays the game's, the call is changed in one go
//! and no thread is halted. This call lies across two groups of 8 bytes, but within one of 16.
//!
//! DriveHUD does without it where the job is not as it should be: the gauge then stands beside the
//! large minimap, and at 4K it makes way only for what the player's own keys bring up.

use std::sync::atomic::Ordering;

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, VirtualProtect};
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use zrox_layout::game::UI_SCENE_JOB;

use super::{mem, patch};

/// The call in the job, its end, and the group of 16 bytes it is in.
const CALL_AT: usize = 36;
const CALL_END: usize = CALL_AT + 5;
const GROUP: usize = 32;
const CALL_REL: u8 = 0xE8;

/// Where the job's call goes. `None`: this is not the game's job.
pub(super) fn goes_to(site: usize, now: &[u8]) -> Option<usize> {
    let orig = UI_SCENE_JOB.bytes;
    if orig.len() != CALL_END || now.len() < CALL_END || orig[CALL_AT] != CALL_REL || now[..=CALL_AT] != orig[..=CALL_AT] {
        return None;
    }
    let by = i32::from_le_bytes(now[CALL_AT + 1..CALL_END].try_into().unwrap());
    Some((site + CALL_END).wrapping_add_signed(by as isize))
}

/// Aims it at `relay`, if it still goes where it went when `seen` was read.
fn aim(site: usize, relay: usize, seen: &[u8]) -> Result<(), String> {
    let by = i32::try_from(relay as i64 - (site + CALL_END) as i64).map_err(|_| "the relay is out of its reach")?.to_le_bytes();
    if !site.is_multiple_of(16) || seen.len() < GROUP + 16 || !std::arch::is_x86_feature_detected!("cmpxchg16b") {
        return Err("its call does not fit one write".into());
    }
    let was: [u8; 16] = seen[GROUP..GROUP + 16].try_into().unwrap();
    let mut new = was;
    new[CALL_AT + 1 - GROUP..CALL_END - GROUP].copy_from_slice(&by);
    let group = site + GROUP;
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: those 16 bytes of the job.
    if unsafe { VirtualProtect(group as *const _, 16, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        return Err("it cannot be made writable".into());
    }
    let mut mine: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: writable now, 16-aligned, the instruction is there; then the page as it was.
    let had = unsafe {
        let had = std::arch::x86_64::cmpxchg16b(group as *mut u128, u128::from_le_bytes(was), u128::from_le_bytes(new), Ordering::SeqCst, Ordering::SeqCst);
        VirtualProtect(group as *const _, 16, old, &mut mine);
        FlushInstructionCache(GetCurrentProcess(), group as *const _, 16);
        had
    };
    if had == u128::from_le_bytes(was) { Ok(()) } else { Err("it changed while DriveHUD went in (another mod at the same moment?)".into()) }
}

/// Has the job of the game at `base` call the mod: `take` gets where the call went and gives where it is to
/// go. Returns both.
pub fn hook(base: usize, take: impl FnOnce(usize) -> usize) -> Result<(usize, usize), String> {
    let site = base + UI_SCENE_JOB.rva as usize;
    let seen = mem::bytes(site, GROUP + 16).ok_or("it is not readable")?.to_vec();
    let went = goes_to(site, &seen).ok_or("it is not the game's code")?;
    if !mem::executable(went) {
        return Err(format!("it calls {went:#x}, which is not code (another mod went away?)"));
    }
    let entry = take(went);
    let block = patch::Block::make(site, entry, patch::FLOOR).or_else(|_| patch::Block::make(site, entry, patch::BLOCK))?;
    if let Err(e) = aim(site, block.relay(), &seen) {
        block.free();
        return Err(e);
    }
    Ok((went, entry))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READ, VirtualAlloc};

    #[test]
    fn the_game_files_job_is_as_expected() {
        let Some(base) = crate::game::tests::map_game_file() else { return };
        let site = base + UI_SCENE_JOB.rva as usize;
        assert_eq!(UI_SCENE_JOB.rva % 16, 0);
        assert!(GROUP <= CALL_AT && CALL_END <= GROUP + 16);
        let now = mem::bytes(site, GROUP + 16).unwrap();
        assert_eq!(goes_to(site, now), Some(base + zrox_layout::game::UI_SCENE_UPDATE as usize));
        // Another mod's aim is followed, other code is not.
        let mut other = now.to_vec();
        other[CALL_AT + 1..CALL_END].copy_from_slice(&0x100i32.to_le_bytes());
        assert_eq!(goes_to(site, &other), Some(site + CALL_END + 0x100));
        other[0] = 0xE9;
        assert_eq!(goes_to(site, &other), None);
    }

    /// High up, as the game lies.
    const MEM_TOP_DOWN: u32 = 0x0010_0000;
    static WENT: AtomicUsize = AtomicUsize::new(0);
    static CAME: AtomicUsize = AtomicUsize::new(0);
    static MOVED: AtomicUsize = AtomicUsize::new(0);

    /// As the mod's `in_movie_job`.
    extern "C" fn stands_in(scene: usize, seconds: f32, what: usize, more: usize) {
        // SAFETY: what the call went to.
        let f: extern "C" fn(usize, f32, usize, usize) = unsafe { std::mem::transmute(WENT.load(SeqCst)) };
        f(scene, seconds, what, more);
        assert_eq!((seconds, what as u8, more as u8), (0.25, 3, 0), "what the job gave");
        CAME.fetch_add(1, SeqCst);
    }

    extern "C" fn takes(_scene: usize) {}

    extern "C" fn moves_on(_scene: usize, _seconds: f32, _what: usize, _more: usize) {
        MOVED.fetch_add(1, SeqCst);
    }

    /// The game's own bytes run in this process, on several threads, while the call is aimed elsewhere: each
    /// run goes through the game's function once, and none through anything else.
    #[test]
    fn the_job_runs_on_while_it_is_hooked() {
        const TAIL: [u8; 18] = [0x48, 0x8b, 0x07, 0x48, 0x89, 0xf9, 0xff, 0x50, 0x10, 0xb0, 0x01, 0x48, 0x83, 0xc4, 0x28, 0x5f, 0x5e, 0xc3];
        // SAFETY: our own fresh page, filled and then made executable; what is called has the job's signature.
        unsafe {
            let page = VirtualAlloc(std::ptr::null(), 0x1000, MEM_RESERVE | MEM_COMMIT | MEM_TOP_DOWN, PAGE_EXECUTE_READWRITE) as usize;
            assert_ne!(page, 0);
            let mut code = UI_SCENE_JOB.bytes.to_vec();
            code.extend(TAIL);
            // The function it calls, through a jump in its reach.
            let near = page + 0x100;
            code[CALL_AT + 1..CALL_END].copy_from_slice(&(0x100 - CALL_END as i32).to_le_bytes());
            std::ptr::copy_nonoverlapping(code.as_ptr(), page as *mut u8, code.len());
            let jump = patch::pack(moves_on as extern "C" fn(usize, f32, usize, usize) as usize);
            std::ptr::copy_nonoverlapping(jump.as_ptr(), near as *mut u8, jump.len());
            let mut old = 0;
            VirtualProtect(page as *const _, 0x1000, PAGE_EXECUTE_READ, &mut old);

            let table: [usize; 3] = [takes as extern "C" fn(usize) as usize; 3];
            let scene: [usize; 1] = [table.as_ptr() as usize];
            #[repr(C)]
            struct Given(*const usize, f32, u8);
            let given = (scene.as_ptr() as usize, 0.25f32, 3u8);
            let job: extern "C" fn(*const Given) -> bool = std::mem::transmute(page);
            let stop = std::sync::atomic::AtomicBool::new(false);
            let ran = AtomicUsize::new(0);
            /// Ends the threads, also when the test fails.
            struct Stops<'a>(&'a std::sync::atomic::AtomicBool);
            impl Drop for Stops<'_> {
                fn drop(&mut self) {
                    self.0.store(true, SeqCst);
                }
            }
            std::thread::scope(|s| {
                let _stops = Stops(&stop);
                for _ in 0..4 {
                    s.spawn(|| {
                        let g = Given(given.0 as *const usize, given.1, given.2);
                        while !stop.load(SeqCst) {
                            assert!(job(&g));
                            ran.fetch_add(1, SeqCst);
                        }
                    });
                }
                let until = |n: usize| {
                    let since = std::time::Instant::now();
                    while ran.load(SeqCst) < n {
                        assert!(since.elapsed().as_secs() < 20, "{} runs of {n}", ran.load(SeqCst));
                        std::thread::yield_now();
                    }
                };
                until(1000);
                // As `hook` does, but at this page.
                let seen = mem::bytes(page, GROUP + 16).unwrap().to_vec();
                assert_eq!(goes_to_any(page, &seen), near);
                WENT.store(near, SeqCst);
                let entry = stands_in as extern "C" fn(usize, f32, usize, usize) as usize;
                let block = patch::Block::make(page, entry, patch::FLOOR).unwrap();
                aim(page, block.relay(), &seen).unwrap();
                assert!(aim(page, block.relay(), &seen).is_err(), "it is not as it was seen any more");
                let after = ran.load(SeqCst);
                until(after + 100_000);
            });
            assert_eq!(MOVED.load(SeqCst), ran.load(SeqCst), "the game's function, once a run");
            assert!(CAME.load(SeqCst) >= 99_000, "{}", CAME.load(SeqCst));
        }
    }

    fn goes_to_any(site: usize, now: &[u8]) -> usize {
        goes_to(site, now).expect("the job")
    }
}
