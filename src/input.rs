//! Keyboard input for the menu: a low-level keyboard hook (the game's own input is the layer's, out of
//! this mod's reach, and the hook is also what keeps the title from getting the menu's keys while it is
//! open -- but only while the game's window is in front: with another window in front the hook neither
//! looks nor keeps anything back), and one look per presented frame -- the frame is the clock, as it is
//! for the layer's own menu, so no timer thread of ours wakes up beside the game.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::{KEYEVENTF_KEYUP, keybd_event};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetForegroundWindow, GetMessageW, GetWindowThreadProcessId, KBDLLHOOKSTRUCT, MSG,
    SetWindowsHookExW, WH_KEYBOARD_LL,
};

use crate::settings::{BACK, CONFIRM, DOWN, LEFT, NEXT_PAGE, PREV_PAGE, RIGHT, SECTION_NEXT, SECTION_PREV, UP};

/// Every virtual key's state, as the hook last saw it.
static KEYS: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;

const VK_F11: usize = 0x7A;

static START: OnceLock<Instant> = OnceLock::new();
/// When the menu was last looked at (ms since [`START`]), so the fallback thread knows a present has
/// stopped coming.
static LOOKED: AtomicU64 = AtomicU64::new(0);
static TUNED: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Starts the hook's thread, and a slow one that looks at the menu only when no frame is presented (the
/// game idle, or the swap chain not hooked): the layer's own menu is driven by its input poll; ours by
/// the present.
pub fn start() {
    std::thread::spawn(hook_thread);
    std::thread::spawn(fallback_thread);
}

/// Whether a key goes on to the title: system keys (Alt, Windows) are never kept back, so Alt+Tab and the
/// like still work with the menu open (Tab alone is the tuning screen's section key, so it is kept back);
/// neither is Print Screen, whose screenshot the system takes as the key passes.
fn passes(vk: usize) -> bool {
    matches!(vk, 0x12 | 0x2C | 0x5B | 0x5C | 0xA4 | 0xA5)
}

/// On the menu opening, lets go of every key the game still holds: the game saw the press before the menu
/// took the keyboard, and would never see the release (a brake held at that moment stayed down for as long
/// as the menu was open). What the hook knows is cleared with it, so the menu starts from nothing held.
fn release_game_keys() {
    for vk in 0..256usize {
        if passes(vk) || !KEYS[vk].swap(false, Ordering::Relaxed) {
            continue;
        }
        // SAFETY: a synthetic key release, the same event the key itself would have sent.
        unsafe { keybd_event(vk as u8, 0, KEYEVENTF_KEYUP, 0) };
    }
}

fn hook_thread() {
    // SAFETY: a global keyboard hook with our own procedure; it lives until the process ends.
    let hook = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), None, 0) };
    if let Err(e) = hook {
        crate::say!("input: the keyboard hook was not set: {e}");
        return;
    }
    crate::say!("input: keyboard hook in");
    let mut msg = MSG::default();
    // SAFETY: a plain message loop for this thread, which the hook is delivered on.
    loop {
        let got = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if !got.as_bool() {
            break;
        }
    }
}

/// Whether the game's own window is the one in front: a low-level hook sees the whole desktop, and with
/// another window in front (the desktop itself, a chat window) nothing of it is ours to keep back.
fn focused() -> bool {
    // SAFETY: a window handle is only read, and the process id is written into a local.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: the system passes a KBDLLHOOKSTRUCT for a keyboard hook.
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let vk = (key.vkCode & 0xff) as usize;
        let message = wparam.0 as u32;
        // Not in front: the key is not seen at all (no state kept, nothing kept back), so the menu goes
        // quiet the moment the player clicks anywhere else.
        if !focused() {
            // SAFETY: the hook's own message, passed on unchanged.
            return unsafe { CallNextHookEx(None, code, wparam, lparam) };
        }
        if message == WM_KEYDOWN || message == WM_SYSKEYDOWN {
            KEYS[vk].store(true, Ordering::Relaxed);
        } else if message == WM_KEYUP || message == WM_SYSKEYUP {
            KEYS[vk].store(false, Ordering::Relaxed);
        }
        // While the menu is open the title gets no keyboard input of its own (the layer's menu does the
        // same with the input it serves). A key we sent ourselves is let through: it is how the game is
        // told about the keys it still held when the menu opened.
        let ours = key.flags.0 & 0x10 != 0; // LLKHF_INJECTED: sent by software, not by the user
        // Alt+Tab stays the system's even with the menu open.
        let alt_tab = vk == 0x09 && (down(0x12) || down(0xA4) || down(0xA5));
        if !ours && crate::vehmenu::is_open() && !passes(vk) && !alt_tab {
            return LRESULT(1);
        }
    }
    // SAFETY: the hook's own message, passed on unchanged.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

fn down(vk: usize) -> bool {
    KEYS[vk].load(Ordering::Relaxed)
}

/// The menu's actions held, from the keys.
fn held() -> u32 {
    let mut held = 0;
    for (vk, action) in [
        (0x26, UP),
        (0x28, DOWN),
        (0x25, LEFT),
        (0x27, RIGHT),
        (0x0D, CONFIRM),
        (0x1B, BACK),
        (0x08, BACK),
        (0x21, PREV_PAGE),
        (0x22, NEXT_PAGE),
    ] {
        if down(vk) {
            held |= action;
        }
    }
    // Tab: the tuning screen's section on, or back with Shift held.
    if down(0x09) {
        held |= if down(0x10) || down(0xA0) || down(0xA1) { SECTION_PREV } else { SECTION_NEXT };
    }
    held
}

/// One look at the keys: the menu's input, and the tunes' look once every 100 ms. Called from the
/// present (once a frame), and from the fallback thread when no present is coming.
pub fn pump() {
    LOOKED.store(now_ms(), Ordering::Relaxed);
    let _ = std::panic::catch_unwind(|| {
        // Another window in front (the desktop, a chat window): the menu reads nothing, and the keys it was
        // holding are forgotten, so a key let go outside the game does not stay held in here.
        static FOCUS: AtomicBool = AtomicBool::new(false);
        let focus = focused();
        if !focus && FOCUS.swap(false, Ordering::Relaxed) {
            for key in &KEYS {
                key.store(false, Ordering::Relaxed);
            }
        } else if focus {
            FOCUS.store(true, Ordering::Relaxed);
        }
        if focus {
            let held = held();
            let f11 = down(VK_F11);
            let anything = KEYS.iter().any(|k| k.load(Ordering::Relaxed));
            crate::vehmenu::input(held, f11, anything);
        }
        // F12: the draw on or off (to tell a stutter of it apart from the rest).
        static F12: AtomicBool = AtomicBool::new(false);
        let f12 = down(0x7B);
        if F12.swap(f12, Ordering::Relaxed) != f12 && f12 {
            crate::overlay::toggle_drawing();
        }
        static OPEN: AtomicBool = AtomicBool::new(false);
        let open = crate::vehmenu::is_open();
        if OPEN.swap(open, Ordering::Relaxed) != open {
            crate::say!("menu: {}", if open { "open" } else { "closed" });
            if open {
                // The keys the game still holds are let go: from here on it gets nothing of them.
                release_game_keys();
                // The image may have been mapped after the start-up's looks: one more, off this thread.
                std::thread::spawn(crate::title::ensure_once);
            }
        }
        let now = now_ms();
        if now.saturating_sub(TUNED.load(Ordering::Relaxed)) >= 100 {
            TUNED.store(now, Ordering::Relaxed);
            crate::horizon_tune::tick();
        }
    });
}

/// Looks at the menu while nothing presents (a paused game, or a swap chain this mod did not see).
fn fallback_thread() {
    loop {
        std::thread::sleep(Duration::from_millis(500));
        if now_ms().saturating_sub(LOOKED.load(Ordering::Relaxed)) > 500 {
            pump();
        }
    }
}
