//! HORIZON's vehicle menu, as a mod for the layer's `mods` folder: a standalone `.asi` that puts the
//! tuning menu (F4 by default; `HORIZON_MENU_KEY` names another key) -- performance, handling, stance,
//! sound, saved tunes -- over the presented frame,
//! without the layer itself.
//!
//! What is reused as it is from REDLINE (GPL-3.0-or-later): the menu (`vehmenu`), the tunes
//! (`horizon_tune`), its look (`fstyle`, `fui`), and the game-side work (`bench_route`, which calls the
//! title's own natives by build 1.0.2.1 offsets and runs them from its script tick).
//!
//! What this mod supplies itself:
//! - the title's image is found in the process (`title`) instead of handed over by the loader;
//! - input comes from a low-level keyboard hook (`input`) instead of the layer's gameinput hook;
//! - the picture is drawn over the layer's swap chain (`overlay`) instead of in its own frame.

mod bench_route;
mod chart;
mod fstyle;
mod fui;
mod input;
mod lang;
mod log;
mod manual_gearbox;
mod overlay;
mod horizon_tune;
#[cfg(feature = "debug")]
mod scene_debug;
mod settings;
mod speedo;
mod title;
mod ui_reserve;
mod vehmenu;

use std::ffi::c_void;
use std::sync::Once;

use windows::Win32::Foundation::{CloseHandle, HINSTANCE};
use windows::Win32::System::Threading::{CreateThread, THREAD_CREATION_FLAGS};

const DLL_PROCESS_ATTACH: u32 = 1;

/// SAFETY: Windows' DLL entry point: nothing is done under the loader lock but starting one thread.
#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_instance: HINSTANCE, reason: u32, _reserved: *mut c_void) -> i32 {
    if reason == DLL_PROCESS_ATTACH {
        // SAFETY: a thread of our own; its handle is closed here.
        unsafe {
            match CreateThread(None, 0, Some(start), None, THREAD_CREATION_FLAGS(0), None) {
                Ok(thread) => {
                    let _ = CloseHandle(thread);
                }
                Err(_) => {}
            }
        }
    }
    1
}

unsafe extern "system" fn start(_: *mut c_void) -> u32 {
    // DllMain runs under the loader lock: let it be released before DXGI and the module list are touched.
    std::thread::sleep(std::time::Duration::from_millis(200));
    init();
    0
}

static ONCE: Once = Once::new();

fn init() {
    ONCE.call_once(|| {
        #[cfg(feature = "debug")]
        {
            log::init();
            subscribe();
        }
        crate::say!("horizon: mod started in process {}", std::process::id());
        // The title's hook: it may be mapped and run at any moment.
        std::thread::spawn(title::hook_when_loaded);
        // The swap chain's: before the layer makes its device and swap chain.
        match overlay::install() {
            Ok(()) => crate::say!("horizon: the overlay is armed"),
            Err(why) => crate::say!("horizon: the overlay is off: {why}"),
        }
        input::start();
        crate::say!("horizon: ready: {} opens the garage menu", input::toggle_name());
    });
}

/// Sends the reused modules' `tracing` events to our log when no other subscriber is in (the layer sets
/// its own first, when this runs inside it; then they go to the layer's log).
#[cfg(feature = "debug")]
fn subscribe() {
    struct Writer;
    impl std::io::Write for Writer {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            log::bytes(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let _ = tracing_subscriber::fmt()
        .with_writer(|| Writer)
        .with_ansi(false)
        .with_target(false)
        .try_init();
}
