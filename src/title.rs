//! The title's image in our process, and the menu's script-tick hook.
//!
//! The image is looked for a few times, not polled: a module first (the layer maps its prepared copy with
//! `LoadLibraryExW`, so it is in the module list), else a walk of the committed regions (a copy mapped
//! by hand starts with its own PE header too). Walking the module list of a game process is not free,
//! and a timer that keeps doing it beside the game is felt as a regular hitch.

use std::time::Duration;

use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, MODULEENTRY32W, Module32FirstW, Module32NextW, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The PE timestamp of game build 1.0.2.1 (Xbox Series X|S), the only one the menu's natives are for.
pub const BUILD: u32 = 1_794_606_036;

/// No image is smaller than this (the title's is a little over 176 MB).
const LEAST_IMAGE: usize = 0x1000_000;

/// The image's build timestamp and size of image, if `base` starts a PE image.
fn pe_of(base: usize) -> Option<(u32, usize)> {
    // SAFETY: the caller passes a module base, whose first page is mapped.
    unsafe {
        if base == 0 || *(base as *const u16) != 0x5a4d {
            return None;
        }
        let e_lfanew = *((base + 0x3c) as *const u32) as usize;
        if e_lfanew < 0x40 || e_lfanew > 0x1000 {
            return None;
        }
        let pe = base + e_lfanew;
        if *(pe as *const u32) != 0x0000_4550 {
            return None;
        }
        let stamp = *((pe + 8) as *const u32);
        let size = *((pe + 24 + 56) as *const u32) as usize;
        Some((stamp, size))
    }
}

/// The same, from a leaf of memory that may not be safely readable in place.
fn pe_at(base: usize) -> Option<(u32, usize)> {
    let mut head = [0u8; 0x1000];
    let mut got = 0usize;
    // SAFETY: our own process; a failed read is reported, not faulted.
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            base as *const _,
            head.as_mut_ptr().cast(),
            head.len(),
            &mut got,
        )
    };
    if ok == 0 || got < 0x200 {
        return None;
    }
    if u16::from_le_bytes([head[0], head[1]]) != 0x5a4d {
        return None;
    }
    let e_lfanew = u32::from_le_bytes([head[0x3c], head[0x3d], head[0x3e], head[0x3f]]) as usize;
    if e_lfanew < 0x40 || e_lfanew + 0x60 > head.len() {
        return None;
    }
    if u32::from_le_bytes([head[e_lfanew], head[e_lfanew + 1], head[e_lfanew + 2], head[e_lfanew + 3]]) != 0x0000_4550 {
        return None;
    }
    let stamp = u32::from_le_bytes([
        head[e_lfanew + 8],
        head[e_lfanew + 9],
        head[e_lfanew + 10],
        head[e_lfanew + 11],
    ]);
    let size = u32::from_le_bytes([
        head[e_lfanew + 0x50],
        head[e_lfanew + 0x51],
        head[e_lfanew + 0x52],
        head[e_lfanew + 0x53],
    ]) as usize;
    Some((stamp, size))
}

static HOOKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn wanted(at: usize) -> Option<(usize, usize)> {
    let (stamp, size) = pe_of(at)?;
    (stamp == BUILD && size >= LEAST_IMAGE).then_some((at, size))
}

/// The title's image in the module list, with how many modules were looked at.
fn by_modules() -> (Option<(usize, usize)>, usize) {
    // SAFETY: a snapshot of this process's modules; the list is read while it lives.
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, GetCurrentProcessId())
        else {
            return (None, 0);
        };
        let mut entry = MODULEENTRY32W { dwSize: size_of::<MODULEENTRY32W>() as u32, ..Default::default() };
        let mut seen = 0;
        let mut found = None;
        if Module32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                seen += 1;
                if let Some(hit) = wanted(entry.modBaseAddr as usize) {
                    found = Some(hit);
                    break;
                }
                if Module32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
        (found, seen)
    }
}

/// The title's image among the committed regions (a copy mapped by hand is not in the module list).
fn by_regions() -> Option<(usize, usize)> {
    let mut at: usize = 0x1_0000;
    let limit: usize = 0x7fff_ffff_0000;
    let mut info = MEMORY_BASIC_INFORMATION::default();
    while at < limit {
        // SAFETY: a query of our own address space.
        let got = unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        if got == 0 {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        if size == 0 {
            break;
        }
        let protect = info.Protect & 0xff;
        let readable = info.State == MEM_COMMIT && (info.Protect & PAGE_GUARD) == 0 && protect != PAGE_NOACCESS;
        if readable
            && size >= LEAST_IMAGE
            && let Some((stamp, image)) = pe_at(base)
            && stamp == BUILD
            && image >= LEAST_IMAGE
        {
            return Some((base, image));
        }
        at = base.saturating_add(size);
    }
    None
}

/// Waits for the title's image, then puts the menu's hook in front of its script tick
/// (`bench_route::apply_asked`).
///
/// The image is mapped within the layer's first moments; a handful of looks over the first half minute is
/// plenty. This thread then ends: nothing of ours keeps walking the module list beside the game.
pub fn hook_when_loaded() {
    let waits = [300u64, 700, 1000, 2000, 4000, 8000, 16000];
    let mut modules = 0;
    for (n, wait) in waits.iter().enumerate() {
        std::thread::sleep(Duration::from_millis(*wait));
        let (found, seen) = by_modules();
        modules = seen;
        if let Some((base, size)) = found {
            install(base, size, "the module list");
            return;
        }
        // Every other look, also among the regions: a copy mapped by hand has no module entry.
        if n % 2 == 1
            && let Some((base, size)) = by_regions()
        {
            install(base, size, "the committed regions");
            return;
        }
    }
    crate::say!("title: no image of build {BUILD} after {} looks ({modules} modules): the menu stays off", waits.len());
}

/// One more look, asked for when the menu is first opened: the image could have been mapped after the
/// looks above. Costs one walk of the module list, once.
pub fn ensure_once() {
    if HOOKED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Some((base, size)) = by_modules().0.or_else(by_regions) {
        install(base, size, "a look at the menu's first open");
    }
}

fn install(base: usize, size: usize, how: &str) {
    // SAFETY: the image of `size` bytes at `base` stays mapped for the process's life; the hook's head
    // is written before the title's scripts reach the handler (installed during the layer's start-up).
    unsafe { crate::bench_route::apply_asked(base, size) };
    HOOKED.store(true, std::sync::atomic::Ordering::Relaxed);
    crate::say!("title: image at {base:#x} (build {BUILD}), size {size:#x}, found in {how}");
}
