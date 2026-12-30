//! Finding the game, checking its build, and linking and starting the DriveHUD mod (zrox) in it.
//!
//! What vodka.exe with Evail's patch and `evail.bin` did before the title ran, DriveHUD does from
//! vodka's `mods` folder while the game starts, without the game file and without `evail-pack`:
//!
//! 1. waits for the game's image (`find`): vodka loads the mods before it maps the game;
//! 2. checks it is build 1.0.2.1, every game address Z-ROX uses, as `zrox-patch` checks the file
//!    (`check`), and how the pad-input job looks: as the game has it, or with other mods' jumps on it
//!    that DriveHUD can live with (`patch::classify`);
//! 3. stands down when the shared page is there already (an older vodka.exe with `evail.bin`);
//! 4. loads the mod built into drivehud.dll and fills its link block (`link`);
//! 5. makes the shared page (`page`) and puts the hook in the pad-input job (`patch`), from where
//!    the mod runs, about 30 times a second.
//!
//! Anything unexpected before step 5 changes nothing in the game: the reason goes to the log and
//! [`attach`] returns it.

mod check;
pub(crate) mod find;
mod iat;
pub(crate) mod link;
mod mem;
mod movies;
pub mod page;
mod patch;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use zrox_layout::game::{INPUT_DISPATCH, SUPPORTED};
use zrox_layout::IMPORT_COUNT;

pub use link::{QueueAction, Unload};
pub use page::{MAGIC, PAGE, PAGE_SIZE};

/// How long [`attach`] waits for the game, and how often it looks.
const WAIT_LIMIT: Duration = Duration::from_secs(10 * 60);
const POLL: Duration = Duration::from_millis(20);

static STARTED: AtomicBool = AtomicBool::new(false);

/// How [`attach`]'s error begins when the game is another build than the one DriveHUD knows.
pub const UNKNOWN_BUILD: &str = "unsupported game build";

/// The game, with DriveHUD's mod running in it.
#[derive(Debug)]
pub struct Attached {
    /// Where the game's image is mapped, and its size.
    pub base: usize,
    pub size: usize,
    /// Its module's file name (`larp-image-<hash>.dll` in vodka).
    pub module: String,
    /// The pad-input job, the relay its call goes to now, and where that call went before.
    pub site: usize,
    pub relay: usize,
    pub resume: usize,
    /// Another mod that was in the job before DriveHUD came, in words (`None`: it was free).
    pub rider: Option<String>,
    /// The mod: where Windows loaded it, and from where.
    pub mod_base: usize,
    pub mod_path: PathBuf,
    /// The shared page ([`PAGE`]).
    pub page: usize,
    /// The mod's `zrox_queue_action` (runs one of its actions by name) and `zrox_unload`.
    pub queue_action: Option<QueueAction>,
    pub unload: Option<Unload>,
}

impl Attached {
    /// One line for the log.
    pub fn describe(&self) -> String {
        format!(
            "game {} at {:#x}; mod {} at {:#x}; hook in game+{:#x} via {:#x}{}; page {:#x}",
            self.module,
            self.base,
            self.mod_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            self.mod_base,
            self.site - self.base,
            self.relay,
            if self.rider.is_some() { ", beside another mod" } else { "" },
            self.page
        )
    }
}

/// Waits for the game, checks it, and links and starts the mod in it (see the module's docs).
/// Blocking, up to 10 minutes; call it on DriveHUD's own thread, never from `DllMain`. Only the
/// first call does anything.
pub fn attach() -> Result<Attached, String> {
    if STARTED.swap(true, Ordering::AcqRel) {
        return Err("DriveHUD went into the game once already".into());
    }
    let done = steps();
    if let Err(e) = &done {
        crate::log!("game: not attached: {e}");
    }
    done
}

fn steps() -> Result<Attached, String> {
    let start = Instant::now();
    crate::log!("game: waiting for the game's image (larp-image-*.dll, or a module built as game_*_master), up to {} min", WAIT_LIMIT.as_secs() / 60);
    let f = find::wait(WAIT_LIMIT, POLL)?;
    let (base, h) = (f.base, &f.header);
    crate::log!(
        "game: found {} at {base:#x} after {} ms (by its {}): timestamp {:#010x}, size {:#x}, PDB {}",
        f.module,
        start.elapsed().as_millis(),
        match f.how {
            find::How::LarpImage => "name",
            find::How::PdbName => "PDB name",
        },
        h.timestamp,
        h.size_of_image,
        h.pdb.as_deref().unwrap_or("none")
    );

    let (checked, seen) = check::build(base, h.timestamp, h.size_of_image)?;
    crate::log!("game: {} checked in memory: {} code sites and {} vtable slots as expected", SUPPORTED.name, checked.sites, checked.vtables);
    if seen.any() {
        crate::log!(
            "game: rewritten there by the port's loader or other mods, as they do: {} TLS reads, {} calls aimed elsewhere, {} hooks, {} addresses moved with the image, {} vtable slots hooked",
            seen.tls,
            seen.calls,
            seen.hooks,
            seen.moved,
            seen.vtables
        );
    }

    let site_rva = INPUT_DISPATCH.site.rva;
    let orig = INPUT_DISPATCH.site.bytes;
    let site = base + site_rva as usize;
    let seen = mem::bytes(site, orig.len()).ok_or("the pad-input job is not readable")?.to_vec();
    let state = patch::classify(site, &seen, orig).ok_or_else(|| {
        let hex: Vec<String> = seen.iter().map(|b| format!("{b:02x}")).collect();
        format!(
            "the pad-input job at game+{site_rva:#x} is {}: neither the game's code nor that with another mod DriveHUD can live with",
            hex.join(" ")
        )
    })?;
    if !mem::executable(state.calls) {
        return Err(format!("the pad-input job calls {:#x}, which is not code (another mod went away?)", state.calls));
    }
    crate::log!("game: the pad-input job at game+{site_rva:#x} is {}", state.describe());

    page::check_free()?;

    let folder = crate::log::own_folder().ok_or("DriveHUD's own folder is unknown")?.join(link::MOD_FOLDER);
    let config = link::config_text()?;
    let m = link::load(&folder).or_else(|e| {
        // A folder it can't write in (vodka under Program Files).
        let spare = crate::log::spare_folder().ok_or_else(|| e.clone())?;
        crate::log!("game: {e}; in {} then", spare.display());
        link::load(&spare).map_err(|e2| format!("{e}; {e2}"))
    })?;
    crate::log!("game: the mod {} loaded at {:#x} (hook entry {:#x})", m.path.display(), m.base, m.entry);

    // Above 4 GB when the game lies high (as vodka maps it); only an image mapped low (a port that
    // keeps its preferred base when that is taken) gets a block below.
    let made = patch::Block::make(site, m.entry, patch::FLOOR).or_else(|_| patch::Block::make(site, m.entry, patch::BLOCK));
    let block = match made {
        Ok(b) => b,
        Err(e) => {
            m.release();
            return Err(e);
        }
    };
    crate::log!("game: relay at {:#x}, then on to {:#x}", block.relay(), state.calls);

    if let Some(keep) = m.host_store {
        keep(crate::settings::read, crate::settings::write, crate::settings::chose);
    }
    if let Some(take) = m.letters {
        // The mod only keeps where they are: it reads them once it draws.
        let numbers: &'static [i16] = crate::draw::letters().leak();
        // SAFETY: numbers that stay, and how many.
        let given = unsafe { take(numbers.as_ptr(), numbers.len()) } != 0;
        crate::log!("game: the gauge's own letters {} the mod", if given { "given to" } else { "are not there for" });
    }
    let values = link::values(base, h.timestamp, state.calls, &config);
    if let Err(e) = link::fill(&m, &values) {
        block.free();
        m.release();
        return Err(e);
    }
    crate::log!("game: mod linked: game base {base:#x}, {IMPORT_COUNT} import slots, {} bytes of settings, mod 1 of 1", config.len());

    if let Err(e) = page::create() {
        block.free();
        m.release();
        return Err(e);
    }
    crate::log!("game: shared page made at {PAGE:#x} (version {}: DriveHUD draws)", page::HOST_DRAWS);

    if let Err(e) = patch::install(site, &block, &seen) {
        page::free();
        block.free();
        m.release();
        return Err(e);
    }
    if let Some(choices) = m.choices {
        crate::native_menu::start(choices);
    }
    crate::log!("game: hook in at the pad-input job's call (its start left as it was, no thread halted)");
    match m.movie_job.ok_or_else(|| "the mod does not ask for it".into()).and_then(|take| movies::hook(base, |went| take(went))) {
        Ok((went, entry)) => crate::log!("game: the mod asks the HUD's movies in the game's own job for them ({entry:#x}, then {went:#x})"),
        Err(e) => crate::log!("game: the HUD's movies are not asked (the game's job for them: {e}): the minimap counts as the large one"),
    }

    let a = Attached {
        base,
        size: h.size_of_image as usize,
        module: f.module,
        site,
        relay: block.relay(),
        resume: state.calls,
        rider: state.shared().then(|| state.describe()),
        mod_base: m.base,
        mod_path: m.path,
        page: PAGE,
        queue_action: m.queue_action,
        unload: m.unload,
    };
    crate::log!("game: attached in {} ms: {}", start.elapsed().as_millis(), a.describe());
    Ok(a)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::OnceLock;

    /// The game file mapped read-only as an image resource (never relocated, not executable), once
    /// per test run; `None` without the file.
    pub fn map_game_file() -> Option<usize> {
        static MAPPED: OnceLock<Option<usize>> = OnceLock::new();
        *MAPPED.get_or_init(|| map_file(&std::env::var_os("DRIVEHUD_GAME_EXE").map(std::path::PathBuf::from).unwrap_or_else(|| super::iat::GAME_EXE.into())))
    }

    /// Any such file, mapped the same way.
    pub fn map_file(path: &std::path::Path) -> Option<usize> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::System::LibraryLoader::{LOAD_LIBRARY_AS_IMAGE_RESOURCE, LoadLibraryExW};
        if !path.exists() {
            return None;
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: a NUL-terminated path; a resource mapping runs nothing.
        let h = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_AS_IMAGE_RESOURCE) } as usize;
        (h != 0).then_some(h & !3)
    }

    /// The real job's bytes in the game file are as the game has them.
    #[test]
    fn the_game_files_job_is_free() {
        let Some(base) = map_game_file() else { return };
        let site = zrox_layout::game::INPUT_DISPATCH.site;
        let seen = super::mem::bytes(base + site.rva as usize, site.bytes.len()).unwrap();
        let state = super::patch::classify(base + site.rva as usize, seen, site.bytes).unwrap();
        assert!(!state.shared());
        assert_eq!(state.calls, base + 0x04FB_D310);
    }

    /// Tests that use the shared page's fixed address or load the mod take turns.
    pub static ONE_AT_A_TIME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The whole of `attach`, in this test process, on vodka's own prepared copy of the game
    /// (`cache\images\larp-image-*.dll`, loaded as vodka loads it: an ordinary module with no entry
    /// point and no imports), moved off its preferred base as plain vodka's ASLR moves it. Nothing
    /// calls the hooked job here: what is checked is what `attach` leaves behind.
    #[test]
    fn attach_to_vodkas_copy_of_the_game() {
        use super::*;
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryExW;
        use windows_sys::Win32::System::Memory::{MEM_RESERVE, PAGE_NOACCESS, VirtualAlloc};
        let path = std::env::var_os("DRIVEHUD_LARP_IMAGE")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| r"cache\images\larp-image-b99f876b74d4a77f.dll".into());
        if !path.exists() {
            println!("no larp-image copy of the game: skipped");
            return;
        }
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let _page = crate::host::ONE_PAGE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // Hold the preferred base, so the loader must move the image.
        // SAFETY: a plain reservation (it may fail if something is there already, which moves it too).
        unsafe { VirtualAlloc(0x1_4000_0000 as *const _, 0x1_0000, MEM_RESERVE, PAGE_NOACCESS) };
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: vodka's prepared copy: no entry point, no imports; loading runs nothing.
        let module = unsafe { LoadLibraryExW(wide.as_ptr(), std::ptr::null_mut(), 0) } as usize;
        assert!(module != 0, "{}", std::io::Error::last_os_error());
        assert_ne!(module, 0x1_4000_0000, "moved off its preferred base");

        let a = attach().expect("attached");
        assert_eq!(a.base, module);
        assert!(a.module.to_ascii_lowercase().starts_with("larp-image-"));
        assert_eq!(a.site, module + INPUT_DISPATCH.site.rva as usize);
        assert!(a.rider.is_none());
        assert_eq!(a.page, PAGE);
        // The job as the game has it up to its call, which goes to the relay.
        let now = mem::bytes(a.site, patch::CALL_END).unwrap();
        assert_eq!(now[..=patch::CALL_AT], INPUT_DISPATCH.site.bytes[..=patch::CALL_AT]);
        assert_eq!(patch::classify(a.site, now, INPUT_DISPATCH.site.bytes), Some(patch::State { calls: a.relay, aimed: true, ridden: false }));
        // The step before it, which calls the job, and the job's start: how other mods find the place.
        let step = [0x48, 0x83, 0xEC, 0x28, 0xE8, 0x07, 0, 0, 0, 0xB0, 0x01, 0x48, 0x83, 0xC4, 0x28, 0xC3];
        assert_eq!(mem::bytes(a.site - step.len(), step.len()), Some(&step[..]));
        // The relay goes to the mod's hook entry, and that on to the game's function.
        let entry = patch::unpack(mem::bytes(a.relay, patch::RELAY).unwrap()).unwrap();
        assert_eq!(a.resume, module + 0x04FB_D310);
        assert!(mem::executable(a.relay) && mem::executable(entry));
        assert!(entry > a.mod_base && entry < a.mod_base + 0x100_0000);
        // The job that moves a movie of the interface on: its call goes to the mod as well.
        let job = module + zrox_layout::game::UI_SCENE_JOB.rva as usize;
        let relay = movies::goes_to(job, mem::bytes(job, 48).unwrap()).expect("the job as the game has it, up to its call");
        let entry = patch::unpack(mem::bytes(relay, patch::RELAY).unwrap()).unwrap();
        assert!(relay != a.relay && mem::executable(entry) && entry > a.mod_base && entry < a.mod_base + 0x100_0000);
        // The mod's link block, filled.
        // SAFETY: the mod's export.
        let link = unsafe { zrox_rt::hot::find_export(a.mod_base, zrox_layout::LINK_EXPORT) }.unwrap();
        let block = mem::bytes(link, zrox_layout::link_offsets::SIZE).unwrap();
        let u64_at = |o: usize| u64::from_le_bytes(block[o..o + 8].try_into().unwrap());
        use zrox_layout::link_offsets as lo;
        assert_eq!(u32::from_le_bytes(block[lo::LINKED..lo::LINKED + 4].try_into().unwrap()), 1);
        assert_eq!(u64_at(lo::GAME_BASE), module as u64);
        assert_eq!(u64_at(lo::HOOK_RESUME), a.resume as u64);
        assert_eq!(u64_at(lo::IMPORTS), (module + 0x067948f0) as u64);
        // The page.
        assert_eq!(page::word(0).load(Ordering::Acquire), MAGIC);
        assert_eq!(page::word(page::VERSION).load(Ordering::Acquire), page::HOST_DRAWS);
        assert!(a.describe().contains("larp-image-"));
        // Only once.
        assert!(attach().is_err());
        page::free();
    }
}
