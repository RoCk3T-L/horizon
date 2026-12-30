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

use crate::settings::{BACK, CONFIRM, DOWN, LEFT, RESET, RIGHT, SECTION_NEXT, SECTION_PREV, UP};

/// Every virtual key's state, as the hook last saw it.
static KEYS: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;

/// The key that opens the menu until `HORIZON_MENU_KEY` names another: F4, which neither the layer nor the
/// title takes.
const TOGGLE_DEFAULT: usize = 0x73;

/// The key that opens the menu: `HORIZON_MENU_KEY` (`F4` by default), read once.
pub fn toggle_key() -> usize {
    static KEY: OnceLock<usize> = OnceLock::new();
    *KEY.get_or_init(|| std::env::var("HORIZON_MENU_KEY").ok().and_then(|v| parse_key(v.trim())).unwrap_or(TOGGLE_DEFAULT))
}

/// Whether a virtual key is held now (the hook's last state).
#[cfg(feature = "debug")]
pub fn key_down(vk: usize) -> bool {
    KEYS.get(vk).is_some_and(|k| k.load(Ordering::Relaxed))
}

/// The toggle key's name, for the interface and the log (`F4`, `INS`, `0x73`).
pub fn toggle_name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| name_of(toggle_key()))
}

/// A virtual-key code from a name (`F4`, `INS`, `A`, `5`) or a raw code (`0x73`, `115`).
fn parse_key(text: &str) -> Option<usize> {
    if let Some(n) = text.strip_prefix(['F', 'f']).and_then(|n| n.parse::<usize>().ok())
        && (1..=24).contains(&n)
    {
        return Some(0x70 + n - 1);
    }
    let named = [
        ("INS", 0x2D),
        ("INSERT", 0x2D),
        ("DEL", 0x2E),
        ("DELETE", 0x2E),
        ("HOME", 0x24),
        ("END", 0x23),
        ("PGUP", 0x21),
        ("PRIOR", 0x21),
        ("PGDN", 0x22),
        ("NEXT", 0x22),
        ("TAB", 0x09),
        ("SPACE", 0x20),
        ("BKSP", 0x08),
        ("BACKSPACE", 0x08),
        ("ENTER", 0x0D),
        ("RETURN", 0x0D),
        ("ESC", 0x1B),
        ("ESCAPE", 0x1B),
    ];
    let upper = text.to_ascii_uppercase();
    if let Some((_, vk)) = named.iter().find(|(name, _)| *name == upper) {
        return Some(*vk);
    }
    if let Some(raw) = upper.strip_prefix("0X") {
        return usize::from_str_radix(raw, 16).ok().filter(|vk| (1..256).contains(vk));
    }
    // A single letter or digit is that key, not a code: `4` is the digit's key, `115` the code of F4.
    let mut chars = upper.chars();
    if let (Some(c), None) = (chars.next(), chars.next())
        && c.is_ascii_alphanumeric()
    {
        return Some(c as usize);
    }
    upper.parse::<usize>().ok().filter(|vk| (1..256).contains(vk))
}

/// The name of a virtual-key code, for the interface: `F4`, `INS`, the letter or digit, else the code.
fn name_of(vk: usize) -> String {
    if (0x70..0x88).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1);
    }
    let named = [
        (0x2D, "INS"),
        (0x2E, "DEL"),
        (0x24, "HOME"),
        (0x23, "END"),
        (0x21, "PGUP"),
        (0x22, "PGDN"),
        (0x09, "TAB"),
        (0x20, "SPACE"),
        (0x08, "BKSP"),
        (0x0D, "ENTER"),
        (0x1B, "ESC"),
    ];
    if let Some((_, name)) = named.iter().find(|(code, _)| *code == vk) {
        return (*name).to_string();
    }
    match u8::try_from(vk).map(|k| k as char) {
        Ok(c) if c.is_ascii_alphanumeric() => c.to_string(),
        _ => format!("0x{vk:02X}"),
    }
}

static START: OnceLock<Instant> = OnceLock::new();
/// When the menu was last looked at (ms since [`START`]), so the fallback thread knows a present has
/// stopped coming.
static LOOKED: AtomicU64 = AtomicU64::new(0);
static TUNED: AtomicU64 = AtomicU64::new(0);
/// What the tunes' look cost, for the beat: its total and its worst, in µs.
#[cfg(feature = "debug")]
static TUNE_US: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static TUNE_WORST: AtomicU64 = AtomicU64::new(0);

/// Takes what the tunes' look cost since the last take: (total µs, worst µs).
#[cfg(feature = "debug")]
pub fn take_tune_cost() -> (u64, u64) {
    (TUNE_US.swap(0, Ordering::Relaxed), TUNE_WORST.swap(0, Ordering::Relaxed))
}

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
/// like still work with the menu open (Tab alone is the menu's to keep back, as every other key is);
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
        // While the menu is open the title gets no keyboard input of its own (the layer's menu does the
        // same with the input it serves). A key we sent ourselves is let through: it is how the game is
        // told about the keys it still held when the menu opened.
        let ours = key.flags.0 & 0x10 != 0; // LLKHF_INJECTED: sent by software, not by the user
        if message == WM_KEYDOWN || message == WM_SYSKEYDOWN {
            let was_down = KEYS[vk].load(Ordering::Relaxed);
            KEYS[vk].store(true, Ordering::Relaxed);
            // A name being typed in the menu takes the character keys before the game could.
            if !was_down && !ours && crate::vehmenu::wants_text() {
                use crate::vehmenu::TextEvent;
                match vk {
                    0x08 => crate::vehmenu::text_event(TextEvent::Backspace),
                    0x0D => crate::vehmenu::text_event(TextEvent::Enter),
                    0x1B => crate::vehmenu::text_event(TextEvent::Escape),
                    _ => {
                        if let Some(c) = typed_char(vk) {
                            crate::vehmenu::text_event(TextEvent::Char(c));
                        }
                    }
                }
            }
        } else if message == WM_KEYUP || message == WM_SYSKEYUP {
            KEYS[vk].store(false, Ordering::Relaxed);
        }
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

/// The character a virtual key types with the current shift state, for the preset name editor.
fn typed_char(vk: usize) -> Option<char> {
    let shift = down(0x10) || down(0xA0) || down(0xA2);
    match vk {
        0x20 => Some(' '),
        0x30..=0x39 => char::from_u32(vk as u32),
        0x41..=0x5A => {
            let c = (vk as u8 as char).to_ascii_lowercase();
            Some(if shift { c.to_ascii_uppercase() } else { c })
        }
        0xBD => Some(if shift { '_' } else { '-' }),
        0xBE => Some('.'),
        _ => None,
    }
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
        // Page Up and Page Down: the tuning screen's section before, or after.
        (0x21, SECTION_PREV),
        (0x22, SECTION_NEXT),
        // R: the reset question, from wherever the cursor is.
        (0x52, RESET),
    ] {
        if down(vk) {
            held |= action;
        }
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
            let toggle = down(toggle_key());
            let anything = KEYS.iter().any(|k| k.load(Ordering::Relaxed));
            crate::vehmenu::input(held, toggle, anything);
        }
        // The speedometer HUD follows the game's picture and telemetry every frame.
        crate::speedo::frame();
        // The game's own bottom-right UI is lifted above the gauge for the frame about to be drawn.
        let moved = crate::ui_reserve::apply_frame();
        let queued = crate::ui_reserve::take_hold();
        // A native UI that just appeared was moved after the game drew it: leave the gauge out of
        // this one frame instead of drawing it over the unshifted UI.
        if moved || queued {
            #[cfg(feature = "debug")]
            tracing::info!(
                moved,
                queued,
                style = ?crate::speedo::style(),
                speedo_drawn = crate::speedo::is_drawn(),
                reserve_px = crate::speedo::reserve_top_px(),
                in_vehicle = crate::bench_route::in_vehicle(),
                hud_visible = crate::bench_route::hud_visible(),
                "input: holding the speedometer HUD for this frame"
            );
            crate::fui::hold_hud();
        }
        // The scene-detection readout sits above everything, even while the gauge is hidden.
        #[cfg(feature = "debug")]
        crate::scene_debug::frame();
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
            #[cfg(feature = "debug")]
            let at = Instant::now();
            crate::horizon_tune::tick();
            #[cfg(feature = "debug")]
            {
                let took = at.elapsed().as_micros() as u64;
                TUNE_US.fetch_add(took, Ordering::Relaxed);
                TUNE_WORST.fetch_max(took, Ordering::Relaxed);
            }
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
