//! The hook in the game's pad-input job (`Cheat_ProcessPadInput`, game+0x1BAE8B0), which runs about
//! 30 times a second on the game's worker threads and is where the Z-ROX runtime does its work.
//!
//! The job is `push rsi; push rdi; push rbx; sub rsp, 30h; mov esi, [..]; mov cl, 1; or esi, 8` and
//! then, 18 bytes in, its first call (the game's function that finds the pad). DriveHUD aims that
//! call at its own entry, by way of a relay (`jmp [rip]; dq entry`) in a fresh 64 KB block within
//! 2 GB of the job; the entry does its work, puts the argument registers back and jumps on to where
//! the call went before.
//!
//! Up to v2.2.1 the hook was a jump over the job's first 7 bytes. Other mods find this place by those
//! bytes: ViceX looks for the step that calls the job together with how the job starts, and with
//! DriveHUD there first it found nothing and left its game actions off (issue 21). Now the start of
//! the job stays the game's, so that a mod that looks for it finds it, and may put its own jump
//! there, whichever of the two comes first.
//!
//! Another mod may ride the job's start already (Z-ROX, causeway-bank, an older DriveHUD): its jump
//! comes back into the job behind the bytes it moved, and so to DriveHUD's call. Another mod may also
//! have aimed the call elsewhere: DriveHUD goes in front of it.
//!
//! Writing: the call's offset lies within one 8-aligned group of 8 bytes, as does the whole call.
//! They are swapped in one go, and only if they still are what DriveHUD saw. No thread is halted: two
//! mods that halt every other thread at the same moment halt each other, and the game stands still
//! for ever (seen with ViceHook). A thread there at that very moment takes the old call or the new.

use std::sync::atomic::{AtomicU64, Ordering};

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_FREE, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE, PAGE_PROTECTION_FLAGS, PAGE_READWRITE, VirtualAlloc,
    VirtualFree, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::mem;

/// `jmp qword ptr [rip+0]`, the 8-byte address follows.
pub const JMP_ABS: [u8; 6] = [0xFF, 0x25, 0, 0, 0, 0];
const CALL_REL: u8 = 0xE8;
const INT3: u8 = 0xCC;
/// Where in the job its call is, and where the call ends.
pub const CALL_AT: usize = 18;
pub const CALL_END: usize = CALL_AT + 5;
/// The instruction before the call (`or esi, 8`): it must be the game's too.
const BEFORE: usize = 15;
/// The group of 8 bytes of the job the call is in.
const GROUP: usize = 16;
/// The block: one allocation granule.
pub const BLOCK: usize = 0x1_0000;
/// The relay's length.
pub const RELAY: usize = 14;
/// Blocks stay this close to the job (below 2 GB, with room for the block itself).
const REACH: usize = 0x7FF0_0000;
/// Blocks are never put below 4 GB: vodka keeps room there for the title's 32-bit heap.
pub const FLOOR: usize = 0x1_0000_0000;

/// The job as DriveHUD finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    /// Where its call goes.
    pub calls: usize,
    /// That is not where the game's own goes: another mod aimed it there.
    pub aimed: bool,
    /// Another mod's jump is on the job's start.
    pub ridden: bool,
}

impl State {
    /// Whether another mod is there already.
    pub fn shared(&self) -> bool {
        self.aimed || self.ridden
    }

    pub fn describe(&self) -> String {
        match (self.ridden, self.aimed) {
            (false, false) => "free".into(),
            (true, false) => "ridden by another mod at its start: DriveHUD's call comes after it".into(),
            (false, true) => format!("used by another mod: its call goes to {:#x}, DriveHUD goes in front", self.calls),
            (true, true) => format!("ridden by another mod at its start, and its call goes to {:#x}: DriveHUD goes in front of that", self.calls),
        }
    }
}

/// The job at `at`, from its first bytes `now`; `orig` are the bytes the game has there. `None`:
/// not the game's code, nor that with other mods' jumps on it.
pub fn classify(at: usize, now: &[u8], orig: &[u8]) -> Option<State> {
    if now.len() != orig.len() || orig.len() != CALL_END || orig[CALL_AT] != CALL_REL {
        return None;
    }
    if now[BEFORE..=CALL_AT] != orig[BEFORE..=CALL_AT] {
        return None;
    }
    // A jump on the start: `jmp rel32`, `jmp [rip+..]`, or `mov rax, address; jmp rax`.
    let jump = now[0] == 0xE9 || now[..2] == [0xFF, 0x25] || now[..2] == [0x48, 0xB8] && now[10..12] == [0xFF, 0xE0];
    let ridden = now[..BEFORE] != orig[..BEFORE];
    if ridden && !jump {
        return None;
    }
    let to = |b: &[u8]| (at + CALL_END).wrapping_add_signed(i32::from_le_bytes(b[CALL_AT + 1..CALL_END].try_into().unwrap()) as isize);
    Some(State { calls: to(now), aimed: to(now) != to(orig), ridden })
}

/// The block's code: the relay to `entry`.
pub fn pack(entry: usize) -> [u8; RELAY] {
    let mut b = [INT3; RELAY];
    b[..6].copy_from_slice(&JMP_ABS);
    b[6..].copy_from_slice(&(entry as u64).to_le_bytes());
    b
}

/// Where a relay goes (`None` when it isn't one).
pub fn unpack(b: &[u8]) -> Option<usize> {
    (b.get(..6)? == JMP_ABS).then(|| u64::from_le_bytes(b[6..RELAY].try_into().unwrap()) as usize)
}

/// The offset the job's call gets to go to `relay`; `None` out of reach.
pub fn offset(site: usize, relay: usize) -> Option<[u8; 4]> {
    i32::try_from(relay as i64 - (site + CALL_END) as i64).ok().map(i32::to_le_bytes)
}

/// The block in memory.
#[derive(Debug)]
pub struct Block {
    pub at: usize,
}

impl Block {
    pub fn relay(&self) -> usize {
        self.at
    }

    /// Makes the block for a hook at `site` that goes to `entry`, executable, read back to check.
    pub fn make(site: usize, entry: usize, floor: usize) -> Result<Block, String> {
        let at = alloc_near(site, floor).ok_or("no free memory within 2 GB of the pad-input job")?;
        let block = Block { at };
        let code = pack(entry);
        // SAFETY: our fresh read-write block, larger than the code.
        unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), at as *mut u8, code.len()) };
        let mut old: PAGE_PROTECTION_FLAGS = 0;
        // SAFETY: our own block.
        if unsafe { VirtualProtect(at as *const _, BLOCK, PAGE_EXECUTE_READ, &mut old) } == 0 {
            block.free();
            return Err("the relay block cannot be made executable".into());
        }
        // SAFETY: plain call on our own block.
        unsafe { FlushInstructionCache(GetCurrentProcess(), at as *const _, code.len()) };
        if mem::bytes(at, RELAY).and_then(unpack) != Some(entry) || offset(site, at).is_none() {
            block.free();
            return Err("the relay block did not read back as written".into());
        }
        Ok(block)
    }

    /// Gives the block back (only while no code can reach it).
    pub fn free(self) {
        // SAFETY: ours, made by `alloc_near`.
        unsafe { VirtualFree(self.at as *mut _, 0, MEM_RELEASE) };
    }
}

/// A fresh 64 KB read-write block within reach of `target` and not below `floor`: the nearest free
/// one below it, else above.
pub fn alloc_near(target: usize, floor: usize) -> Option<usize> {
    let down = |a: usize| a & !(BLOCK - 1);
    let (lo, hi) = (target.saturating_sub(REACH).max(floor).max(BLOCK), target.saturating_add(REACH));
    let try_at = |a: usize| -> Option<usize> {
        // SAFETY: an allocation at a free, 64 KB-aligned address (fails harmlessly when taken meanwhile).
        let p = unsafe { VirtualAlloc(a as *const _, BLOCK, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) } as usize;
        (p != 0).then_some(p)
    };
    let mut a = down(target).checked_sub(BLOCK);
    while let Some(at) = a.filter(|&at| at >= lo) {
        let Some(m) = mem::region(at) else { break };
        if m.State == MEM_FREE {
            if let Some(p) = try_at(at) {
                return Some(p);
            }
        }
        let next = if m.State == MEM_FREE { at } else { at.min(m.AllocationBase as usize) };
        a = down(next).checked_sub(BLOCK);
    }
    let mut a = down(target).saturating_add(BLOCK).max(down(lo));
    while a.saturating_add(BLOCK) <= hi {
        let Some(m) = mem::region(a) else { break };
        if m.State == MEM_FREE {
            if let Some(p) = try_at(a) {
                return Some(p);
            }
            a += BLOCK;
        } else {
            a = (a + BLOCK).max(down((m.BaseAddress as usize).saturating_add(m.RegionSize).saturating_add(BLOCK - 1)));
        }
    }
    None
}

/// Puts the hook in: the call of the job at `site`, last seen as `seen`, goes to the block's relay.
/// Refused when the job changed since.
pub fn install(site: usize, block: &Block, seen: &[u8]) -> Result<(), String> {
    let new = offset(site, block.relay()).ok_or("the relay is out of reach of the job")?;
    if seen.len() != CALL_END || !site.is_multiple_of(8) {
        return Err("internal: the job's call does not fit one write".into());
    }
    let changed = || Err("the pad-input job changed while DriveHUD went in (another mod at the same moment?)".into());
    let group = site + GROUP;
    // SAFETY: readable (checked when classified, and the job goes on behind its call), 8-aligned; the
    // image stays mapped.
    let was = unsafe { &*(group as *const AtomicU64) }.load(Ordering::SeqCst);
    let mut eight = was.to_le_bytes();
    if eight[..CALL_END - GROUP] != seen[GROUP..] {
        return changed();
    }
    eight[CALL_AT + 1 - GROUP..CALL_END - GROUP].copy_from_slice(&new);
    let mut old: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: those 8 bytes of the job.
    if unsafe { VirtualProtect(group as *const _, 8, PAGE_EXECUTE_READWRITE, &mut old) } == 0 {
        return Err("the pad-input job cannot be made writable".into());
    }
    // SAFETY: writable now, 8-aligned, and only ever changed in whole.
    let stored = unsafe { &*(group as *const AtomicU64) }.compare_exchange(was, u64::from_le_bytes(eight), Ordering::SeqCst, Ordering::SeqCst);
    let mut mine: PAGE_PROTECTION_FLAGS = 0;
    // SAFETY: as above; back to what it was.
    unsafe {
        VirtualProtect(group as *const _, 8, old, &mut mine);
        FlushInstructionCache(GetCurrentProcess(), group as *const _, 8);
    }
    if stored.is_err() { changed() } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    const MEM_TOP_DOWN: u32 = 0x0010_0000;

    const GAME: &[u8] = zrox_layout::game::CHEAT_PROCESS_PAD_INPUT.bytes;

    #[test]
    fn the_games_call_fits_one_write() {
        assert_eq!(GAME.len(), CALL_END);
        assert_eq!(GAME[CALL_AT], CALL_REL);
        assert_eq!(GAME[BEFORE..CALL_AT], [0x83, 0xCE, 0x08], "or esi, 8");
        assert_eq!(zrox_layout::game::CHEAT_PROCESS_PAD_INPUT.rva % 16, 0);
        assert_eq!(CALL_AT / 8, (CALL_END - 1) / 8, "the whole call in one group of 8");
        assert_eq!(GROUP, CALL_AT / 8 * 8);
    }

    /// `GAME` with `b` at `at`.
    fn with(at: usize, b: &[u8]) -> Vec<u8> {
        let mut v = GAME.to_vec();
        v[at..at + b.len()].copy_from_slice(b);
        v
    }

    #[test]
    fn classify_the_shapes() {
        let at = 0x7ff6_01ba_e8b0usize;
        let own = at + CALL_END + 0x0340_EA49;
        let see = |now: &[u8]| classify(at, now, GAME);
        assert_eq!(see(GAME), Some(State { calls: own, aimed: false, ridden: false }));
        let ridden = Some(State { calls: own, aimed: false, ridden: true });
        assert_eq!(see(&with(0, &[0xE9, 0x10, 0, 0, 0, 0xCC, 0xCC])), ridden, "Z-ROX, DriveHUD up to 2.2.1");
        assert_eq!(see(&with(0, &[0xE9, 0xF0, 0xFF, 0xFF, 0xFF])), ridden, "causeway-bank");
        assert_eq!(see(&with(0, &[0xE9, 0x10, 0, 0, 0, 0x90, 0x90])), ridden, "any other jump");
        assert_eq!(see(&with(0, &[0xFF, 0x25, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8])), ridden, "an absolute jump over 14 bytes");
        assert_eq!(see(&with(0, &[0x48, 0xB8, 1, 2, 3, 4, 5, 6, 7, 8, 0xFF, 0xE0])), ridden, "by way of rax");
        assert_eq!(see(&with(CALL_AT + 1, &[0x10, 0, 0, 0])), Some(State { calls: at + CALL_END + 0x10, aimed: true, ridden: false }));
        // Anything else is refused.
        assert_eq!(see(&with(2, &[0x55])), None, "another build");
        assert_eq!(see(&with(9, &[0x00])), None, "another build");
        assert_eq!(see(&with(0, &[0x48, 0xB8])), None, "no jump");
        assert_eq!(see(&with(CALL_AT, &[0xE9])), None, "no call");
        assert_eq!(see(&with(16, &[0xCF])), None, "the instruction before it differs");
        assert_eq!(see(&GAME[..20]), None);
    }

    #[test]
    fn pack_and_unpack() {
        let (site, entry) = (0x7ff6_01ba_e8b0usize, 0x7ff9_1234_5670usize);
        assert_eq!(unpack(&pack(entry)), Some(entry));
        assert_eq!(unpack(&[0u8; 40]), None);
        assert_eq!(offset(site, site + CALL_END + 5), Some([5, 0, 0, 0]));
        assert_eq!(offset(site, site + 0x8000_0000 + CALL_END), None, "out of reach above");
        assert_eq!(offset(site, site - 0x8000_0000), None, "out of reach below");
        assert!(offset(site, site + 0x7FFF_FFFF + CALL_END).is_some(), "just in reach");
    }

    // ---- live: a stand-in for the job in memory, hooked in both orders ----

    /// The job's shape: `push rsi; push rdi; push rbx; sub rsp, 30h; mov esi, 0; nop; mov cl, 1;
    /// or esi, 8; call pad`, then `add eax, esi; add rsp, 30h; pop rbx; pop rdi; pop rsi; ret`.
    /// At [`PAD`]: `movzx eax, cl; add eax, 20; ret`. It gives 1 + 20 + 8 = 29 while the call's
    /// argument and esi come through whole.
    const JOB: [u8; 34] = [
        0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0xbe, 0, 0, 0, 0, 0x90, 0xb1, 0x01, 0x83, 0xce, 0x08, 0xe8, (PAD - CALL_END) as u8, 0, 0, 0, 0x01, 0xf0, 0x48, 0x83, 0xc4,
        0x30, 0x5b, 0x5f, 0x5e, 0xc3, 0xcc,
    ];
    const PAD: usize = 0x40;
    const FINDS_PAD: [u8; 7] = [0x0f, 0xb6, 0xc1, 0x83, 0xc0, 20, 0xc3];
    const ORIG: &[u8] = JOB.split_at(CALL_END).0;

    /// The stand-in in a fresh RWX block high up (as the game's image is), at a 16-byte boundary.
    fn put() -> usize {
        // SAFETY: plain allocation, then our own block.
        unsafe {
            let p = VirtualAlloc(std::ptr::null(), BLOCK, MEM_RESERVE | MEM_COMMIT | MEM_TOP_DOWN, PAGE_EXECUTE_READWRITE) as usize;
            assert!(p != 0);
            std::ptr::write_bytes(p as *mut u8, 0xcc, BLOCK);
            std::ptr::copy_nonoverlapping(JOB.as_ptr(), p as *mut u8, JOB.len());
            std::ptr::copy_nonoverlapping(FINDS_PAD.as_ptr(), (p + PAD) as *mut u8, FINDS_PAD.len());
            p
        }
    }

    fn now(at: usize) -> Vec<u8> {
        mem::bytes(at, CALL_END).unwrap().to_vec()
    }

    fn call(at: usize) -> i32 {
        // SAFETY: the stand-in.
        let f: extern "C" fn() -> i32 = unsafe { std::mem::transmute(at) };
        f()
    }

    /// A hook entry at the call: hands the argument on to where `$to` says and changes the answer.
    macro_rules! entry {
        ($name:ident, $to:ident, |$v:ident| $e:expr) => {
            static $to: AtomicUsize = AtomicUsize::new(0);
            extern "C" fn $name(which: u8) -> i32 {
                // SAFETY: the function the call went to before.
                let f: extern "C" fn(u8) -> i32 = unsafe { std::mem::transmute($to.load(SeqCst)) };
                let $v = f(which);
                $e
            }
        };
    }

    /// Hooks the stand-in as `steps` does the game.
    fn hook(at: usize, entry: usize, to: &AtomicUsize) -> State {
        let seen = now(at);
        let state = classify(at, &seen, ORIG).unwrap();
        let block = Block::make(at, entry, 0).unwrap();
        // Known before the hook can be called.
        to.store(state.calls, SeqCst);
        install(at, &block, &seen).unwrap();
        state
    }

    /// Another mod's jump on the job's start: a block with `mov byte ptr [rip+..], 1`-like work would
    /// do; this one counts in its own block (`inc dword ptr [rip+21]`), runs the 7 bytes it moved and
    /// goes back.
    fn ride(at: usize, filler: [u8; 2]) -> usize {
        let b = alloc_near(at, 0).unwrap();
        let mut code = vec![0xff, 0x05, 21, 0, 0, 0];
        code.extend_from_slice(&JOB[..7]);
        code.extend_from_slice(&JMP_ABS);
        code.extend_from_slice(&((at + 7) as u64).to_le_bytes());
        assert_eq!(code.len(), 27);
        let mut old = 0;
        // SAFETY: our own blocks.
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), b as *mut u8, code.len());
            VirtualProtect(b as *const _, BLOCK, PAGE_EXECUTE_READWRITE, &mut old);
            let rel = i32::try_from(b as i64 - (at as i64 + 5)).unwrap().to_le_bytes();
            let jump = [0xE9, rel[0], rel[1], rel[2], rel[3], filler[0], filler[1]];
            std::ptr::copy_nonoverlapping(jump.as_ptr(), at as *mut u8, 7);
        }
        b + 27
    }

    fn counted(at: usize) -> u32 {
        // SAFETY: the rider's counter, in its own block.
        unsafe { (at as *const u32).read_unaligned() }
    }

    entry!(doubles, TO_A, |v| v * 2);
    #[test]
    fn the_jobs_start_stays_the_games() {
        let at = put();
        assert_eq!(call(at), 29);
        let state = hook(at, doubles as *const () as usize, &TO_A);
        assert_eq!(state, State { calls: at + PAD, aimed: false, ridden: false });
        assert_eq!(call(at), 21 * 2 + 8, "DriveHUD in between, the argument and esi whole");
        // Whoever looks for the job by its bytes up to the call finds them (ViceX: the first 9).
        assert_eq!(now(at)[..=CALL_AT], JOB[..=CALL_AT]);
        assert_eq!(mem::bytes(at, JOB.len()).unwrap()[CALL_END..], JOB[CALL_END..], "and what follows the call");
        // And may ride its start then.
        let n = ride(at, [0xCC, 0xCC]);
        assert_eq!(call(at), 21 * 2 + 8);
        assert_eq!(counted(n), 1, "both ran");
    }

    entry!(plus_one, TO_B, |v| v + 1);
    #[test]
    fn another_mod_on_the_start_first() {
        for filler in [[0xCC, 0xCC], [JOB[5], JOB[6]], [0x90, 0x90]] {
            let at = put();
            let n = ride(at, filler);
            let state = hook(at, plus_one as *const () as usize, &TO_B);
            assert_eq!(state, State { calls: at + PAD, aimed: false, ridden: true });
            assert_eq!(call(at), 21 + 1 + 8);
            assert_eq!(counted(n), 1, "both ran");
        }
    }

    entry!(times_three, TO_C, |v| v * 3);
    entry!(minus_one, TO_D, |v| v - 1);
    #[test]
    fn another_mod_on_the_call_first() {
        let at = put();
        hook(at, times_three as *const () as usize, &TO_C);
        let state = hook(at, minus_one as *const () as usize, &TO_D);
        assert!(state.aimed && !state.ridden && state.calls != at + PAD);
        assert_eq!(call(at), 21 * 3 - 1 + 8, "DriveHUD, then the other mod, then the game");
    }

    #[test]
    fn a_changed_job_is_not_written() {
        let at = put();
        let seen = now(at);
        let block = Block::make(at, doubles as *const () as usize, 0).unwrap();
        let mut stale = seen.clone();
        stale[CALL_AT + 2] ^= 0xFF;
        assert!(install(at, &block, &stale).unwrap_err().contains("changed"));
        assert_eq!(now(at), seen, "untouched");
        block.free();
    }

    #[test]
    fn blocks_stay_near_and_above_the_floor() {
        let at = put();
        let b = alloc_near(at, FLOOR).expect("a block");
        assert!(b >= FLOOR);
        assert!(offset(at, b).is_some());
        Block { at: b }.free();
        // A target under the floor gets nothing below the floor.
        assert!(alloc_near(0x2000_0000, FLOOR).is_none_or(|p| p >= FLOOR));
    }
}
