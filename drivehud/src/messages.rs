//! The keys, clicks and wheel that reach the port as messages of its window.
//!
//! The ports ask Windows which keys are down (`input`), but the mouse's buttons and wheel they take from
//! the window's messages, and so with the open menu a click still fired a shot and the wheel changed weapons
//! (2026-12-28). The native renderers count a key's message as a press too. While the menu is open, a hook on
//! the window's own thread makes such messages into nothing before the port sees them. Only what goes
//! *down*: what is let go is always told, or a button would stay down for the port.
//!
//! The mouse's movement comes as WM_INPUT, and a port reads it with GetRawInputData, which DriveHUD answers
//! (`input`). TrueKeys takes that function from Windows itself, on a thread and a window of its own: with it
//! (Darner and Bogdy have it built in, and it is a mod for the others) the camera turned with the open menu
//! (2026-12-30). So the same hook is also on the thread that the mouse's reports go to.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::{GetRawInputData, GetRegisteredRawInputDevices, RAWINPUTDEVICE, RAWINPUTHEADER, RID_HEADER, RIM_TYPEMOUSE};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

/// A hook, and the thread it is on.
struct Hook {
    hook: usize,
    thread: u32,
    /// The thread on which none could be put, not to be tried at each poll.
    refused: u32,
}

struct Set {
    /// On the window's thread.
    window: Hook,
    /// On the one that the mouse's reports go to, where that is another.
    mouse: Hook,
    /// When that one was last looked for.
    looked: Option<Instant>,
    /// When the menu was last open.
    open: Option<Instant>,
}

static SET: Mutex<Set> = Mutex::new(Set { window: Hook::NONE, mouse: Hook::NONE, looked: None, open: None });
/// Everything that goes down is kept from the port.
static ALL: AtomicBool = AtomicBool::new(false);
/// After the menu closed, the message of the key that closed it may still be on its way.
const AFTER: Duration = Duration::from_millis(250);
/// How often the mouse's thread is looked for while the menu is open: it may be made later, or change.
const LOOK: Duration = Duration::from_millis(250);

/// Whether the port is not to get this message; `kept` tells for a key alone.
fn withheld(message: u32, wparam: usize, lparam: isize, all: bool, kept: impl Fn(i32) -> bool) -> bool {
    match message {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK | WM_MBUTTONDBLCLK
        | WM_XBUTTONDBLCLK | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => all,
        WM_KEYDOWN => all || kept(wparam as i32),
        // Alt + F4 and the like stay Windows' own. F10 comes this way without Alt.
        WM_SYSKEYDOWN => lparam & 1 << 29 == 0 && kept(wparam as i32),
        _ => false,
    }
}

unsafe extern "system" fn got(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && lparam != 0 {
        // SAFETY: with HC_ACTION this is the message being handed over, ours to change.
        let m = unsafe { &mut *(lparam as *mut MSG) };
        let all = ALL.load(Ordering::Acquire);
        if withheld(m.message, m.wParam, m.lParam, all, crate::input::key_kept) {
            m.message = WM_NULL;
        } else if m.message == WM_INPUT && all && of_a_mouse(m.lParam) {
            // Windows asks that a report is given back to it. One that is only looked at stays in the queue.
            if wparam == PM_REMOVE as usize {
                // SAFETY: the message as it came.
                unsafe { DefWindowProcW(m.hwnd, m.message, m.wParam, m.lParam) };
            }
            m.message = WM_NULL;
        }
    }
    // SAFETY: as Windows asks of a hook.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// Whether the report of a WM_INPUT is a mouse's.
fn of_a_mouse(report: isize) -> bool {
    let mut head = RAWINPUTHEADER::default();
    let mut size = size_of::<RAWINPUTHEADER>() as u32;
    // SAFETY: room for the header alone, which is what is asked for.
    let got = unsafe { GetRawInputData(report as _, RID_HEADER, (&raw mut head).cast(), &mut size, size) };
    got == size_of::<RAWINPUTHEADER>() as u32 && head.dwType == RIM_TYPEMOUSE
}

/// The thread that this program's reports of the mouse go to, if they go to a window.
fn mouse_thread() -> Option<u32> {
    let mut all = [RAWINPUTDEVICE::default(); 16];
    let mut count = all.len() as u32;
    // SAFETY: room for `count` entries of that size; with more of them than that nothing is written.
    let got = unsafe { GetRegisteredRawInputDevices(all.as_mut_ptr(), &mut count, size_of::<RAWINPUTDEVICE>() as u32) };
    // The mouse is usage 2 of the generic desktop's page.
    let mouse = all.get(..got as usize)?.iter().find(|d| (d.usUsagePage, d.usUsage) == (1, 2))?;
    let mut process = 0;
    // SAFETY: plain queries; without a window there is no thread.
    let thread = unsafe { GetWindowThreadProcessId(mouse.hwndTarget, &mut process) };
    (thread != 0 && process == std::process::id()).then_some(thread)
}

/// The thread of the window in front, if it is this program's.
fn window_thread() -> Option<u32> {
    let mut process = 0;
    // SAFETY: plain queries; without a window there is no thread.
    let thread = unsafe { GetWindowThreadProcessId(GetForegroundWindow(), &mut process) };
    (thread != 0 && process == std::process::id()).then_some(thread)
}

/// Called at each poll, on DriveHUD's own thread: whether the menu is `open`. The hook is on while it is, and
/// where keys count by their messages (`always`) all the time.
pub fn step(open: bool, always: bool) {
    ALL.store(open, Ordering::Release);
    let mut set = SET.lock().unwrap_or_else(PoisonError::into_inner);
    if open {
        set.open = Some(Instant::now());
    }
    let was_open = set.open.is_some_and(|at| at.elapsed() < AFTER);
    let window = if always || was_open { window_thread() } else { None };
    if !always && !was_open {
        set.window.off();
    } else if let Some(thread) = window
        && let Some(done) = set.window.on(thread)
    {
        static SAID: AtomicBool = AtomicBool::new(false);
        match done {
            Err(e) => crate::log!("input: the window's messages could not be kept from the game: {e}"),
            Ok(()) if !SAID.swap(true, Ordering::Relaxed) => crate::log!("input: clicks and the wheel are kept from the game while the menu is open"),
            Ok(()) => {}
        }
    }
    if !was_open {
        set.mouse.off();
        set.looked = None;
    } else if let Some(front) = window
        && set.looked.is_none_or(|at| at.elapsed() >= LOOK)
    {
        set.looked = Some(Instant::now());
        match mouse_thread().filter(|&t| t != front) {
            None => set.mouse.off(),
            Some(thread) => {
                static SAID: AtomicBool = AtomicBool::new(false);
                match set.mouse.on(thread) {
                    Some(Err(e)) => crate::log!("input: the mouse's own thread could not be kept from the game: {e}"),
                    Some(Ok(())) if !SAID.swap(true, Ordering::Relaxed) => {
                        crate::log!("input: the mouse is read on a thread of its own: it is kept from the game there too while the menu is open");
                    }
                    _ => {}
                }
            }
        }
    }
}

impl Hook {
    const NONE: Self = Self { hook: 0, thread: 0, refused: 0 };

    /// Puts the hook on `thread`, and takes it off another. `None`: it is there, or was refused before.
    fn on(&mut self, thread: u32) -> Option<std::io::Result<()>> {
        if self.hook != 0 && self.thread == thread || self.refused == thread {
            return None;
        }
        self.off();
        // SAFETY: a thread of this process, and a function of this module, which stays.
        self.hook = unsafe { SetWindowsHookExW(WH_GETMESSAGE, Some(got), std::ptr::null_mut(), thread) } as usize;
        self.thread = thread;
        Some(if self.hook == 0 {
            self.refused = thread;
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        })
    }

    fn off(&mut self) {
        if self.hook != 0 {
            // SAFETY: our own hook, taken off by the thread that put it there.
            unsafe { UnhookWindowsHookEx(self.hook as _) };
            self.hook = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_goes_down_is_kept() {
        let open = |m, w, l| withheld(m, w, l, true, |_| true);
        assert!(open(WM_LBUTTONDOWN, 1, 0) && open(WM_XBUTTONDOWN, 0, 0) && open(WM_MOUSEWHEEL, 0, 0) && open(WM_KEYDOWN, 0x26, 0));
        for up in [WM_LBUTTONUP, WM_RBUTTONUP, WM_XBUTTONUP, WM_KEYUP, WM_SYSKEYUP, WM_MOUSEMOVE, WM_CLOSE, WM_INPUT] {
            assert!(!open(up, 1, 0), "{up:#x}");
        }
        assert!(!open(WM_SYSKEYDOWN, 0x73, 1 << 29), "Alt + F4");
        // The menu closed: only the keys that are DriveHUD's.
        let shut = |m, w| withheld(m, w, 0, false, |vk| vk == 0x72 || vk == 0x79);
        assert!(shut(WM_KEYDOWN, 0x72) && shut(WM_SYSKEYDOWN, 0x79));
        assert!(!shut(WM_KEYDOWN, 0x41) && !shut(WM_LBUTTONDOWN, 1) && !shut(WM_MOUSEWHEEL, 0));
    }

    /// A thread of its own for the mouse, as TrueKeys has it: it is found while the window is there, and the
    /// hook goes on and off it.
    #[test]
    fn the_mouse_s_own_thread_is_found() {
        use windows_sys::Win32::UI::Input::{RIDEV_INPUTSINK, RIDEV_REMOVE, RegisterRawInputDevices};
        let (tell, told) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let reads = std::thread::spawn(move || {
            // SAFETY: a window of this thread's own, of a class that Windows has.
            unsafe {
                let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
                let w = CreateWindowExW(0, class.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
                let one = RAWINPUTDEVICE { usUsagePage: 1, usUsage: 2, dwFlags: RIDEV_INPUTSINK, hwndTarget: w };
                let done = RegisterRawInputDevices(&one, 1, size_of::<RAWINPUTDEVICE>() as u32) != 0;
                tell.send(done.then(|| windows_sys::Win32::System::Threading::GetCurrentThreadId())).unwrap();
                let _ = stopped.recv();
                let none = RAWINPUTDEVICE { dwFlags: RIDEV_REMOVE, hwndTarget: std::ptr::null_mut(), ..one };
                RegisterRawInputDevices(&none, 1, size_of::<RAWINPUTDEVICE>() as u32);
                DestroyWindow(w);
            }
        });
        let thread = told.recv().unwrap().expect("the mouse registered");
        assert_eq!(mouse_thread(), Some(thread));
        let mut hook = Hook::NONE;
        assert!(matches!(hook.on(thread), Some(Ok(()))));
        assert!(hook.on(thread).is_none(), "it is there already");
        hook.off();
        assert_eq!(hook.hook, 0);
        stop.send(()).unwrap();
        reads.join().unwrap();
        assert_eq!(mouse_thread(), None);
        assert!(!of_a_mouse(0), "no report");
        assert!(matches!(hook.on(thread), Some(Err(_))), "the thread is gone");
        assert!(hook.on(thread).is_none(), "and is not tried again");
    }

    /// A window's thread as the ports have it, with messages posted to it.
    #[test]
    fn the_hook_makes_them_into_nothing() {
        // SAFETY: this thread's own queue and hook.
        unsafe {
            let mut m: MSG = std::mem::zeroed();
            PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
            let me = windows_sys::Win32::System::Threading::GetCurrentThreadId();
            let hook = SetWindowsHookExW(WH_GETMESSAGE, Some(got), std::ptr::null_mut(), me);
            assert!(!hook.is_null());
            let mut through = |open: bool| {
                ALL.store(open, Ordering::Release);
                for sent in [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL] {
                    PostThreadMessageW(me, sent, 0, 0);
                }
                let mut seen = Vec::new();
                while PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    seen.push(m.message);
                }
                seen
            };
            assert_eq!(through(true), [WM_NULL, WM_LBUTTONUP, WM_NULL]);
            assert_eq!(through(false), [WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEWHEEL]);
            UnhookWindowsHookEx(hook);
        }
    }
}
