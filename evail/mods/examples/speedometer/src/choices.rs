//! The menu's main choices in one number, for a host that has them in a second menu too (2026-12-30: DriveHUD's
//! rows in Native Settings, the game's own settings). It asks with [`drivehud_choices`] from its own thread; what
//! it wants is taken on the game's (`crate::take_choices`).

use core::sync::atomic::{AtomicU32, Ordering};

/// The number is one (0: none yet, or none wanted).
const READY: u32 = 1 << 31;
/// In the style's place: the speedometer is off.
pub const NO_GAUGE: u32 = 0xFF;

static WANTED: AtomicU32 = AtomicU32::new(0);
static NOW: AtomicU32 = AtomicU32::new(0);

/// The ids `store.txt` has too: the style in the lowest eight bits, then the position, then the size in percent;
/// bit 24 mph, bit 25 hidden in first person.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choices {
    pub style: u32,
    pub place: u32,
    pub size: u32,
    pub mph: bool,
    pub hide_in_first_person: bool,
}

impl Choices {
    fn word(self) -> u32 {
        READY | self.style & 0xFF | (self.place & 0xFF) << 8 | (self.size & 0xFF) << 16 | u32::from(self.mph) << 24 | u32::from(self.hide_in_first_person) << 25
    }

    fn of(word: u32) -> Option<Choices> {
        (word & READY != 0).then_some(Choices {
            style: word & 0xFF,
            place: word >> 8 & 0xFF,
            size: word >> 16 & 0xFF,
            mph: word & 1 << 24 != 0,
            hide_in_first_person: word & 1 << 25 != 0,
        })
    }
}

/// What the host wants, once.
pub fn wanted() -> Option<Choices> {
    Choices::of(WANTED.swap(0, Ordering::AcqRel))
}

/// What the host is told from now on.
pub fn tell(now: Choices) {
    NOW.store(now.word(), Ordering::Release);
}

/// The choices as they are now (0: the mod has not started). `wanted`: what they are to be, 0 to only ask.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub extern "C" fn drivehud_choices(wanted: u32) -> u32 {
    if wanted != 0 {
        WANTED.store(wanted, Ordering::Release);
    }
    NOW.load(Ordering::Acquire)
}

/// The host's letters for the arc on the minimap (`crate::glyphs::offer`), before the mod is linked. 0: none given.
///
/// # Safety
/// `numbers` must point at `len` readable numbers that stay as they are.
#[cfg_attr(not(test), unsafe(no_mangle))]
pub unsafe extern "C" fn drivehud_letters(numbers: *const i16, len: usize) -> i32 {
    if numbers.is_null() || len == 0 {
        return 0;
    }
    // SAFETY: the caller's promise.
    crate::glyphs::offer(unsafe { core::slice::from_raw_parts(numbers, len) });
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn there_and_back() {
        let c = Choices { style: 4, place: 5, size: 150, mph: true, hide_in_first_person: false };
        assert_eq!(Choices::of(c.word()), Some(c));
        assert_eq!(c.word(), 0x8196_0504, "the host has the same places for them");
        assert_eq!(Choices::of(0), None);
        assert_eq!(drivehud_choices(c.word()), 0, "nothing told yet");
        assert_eq!((wanted(), wanted()), (Some(c), None));
        tell(c);
        assert_eq!(drivehud_choices(0), c.word());
        assert_eq!(wanted(), None);
    }
}
