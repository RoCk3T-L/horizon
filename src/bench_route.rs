//! The game-side work of the tuning menu: the player's car's tune (engine power, top speed), and the
//! submodules' own (`handling`, `wheels`, `stance`, `smoke`, `carvol`, `enginesnd`), run from the
//! game's own script tick.
//!
//! The game's scripts call natives through handlers `void(NativeContext*)`,
//! arguments and results in 8-byte cells (an entity or a vector takes two).
//! The handlers used here are found by their offsets in build 1.0.2.1, and
//! each is checked to be the native expected: a handler opens with
//! `cmp dword [rcx+10h], 0` (the argument count) and a `js` to a cold block
//! that writes the native's 64-bit id with `mov r64, imm64`, which must be
//! the id asked for. As in ViceHook (MIT), whose approach this follows; see
//! `THIRD-PARTY.md`.
//!
//! The work runs on the game's script update path: PLAYER_PED_ID's handler
//! is hooked, as nearly every game script calls it every frame. Every native
//! call goes through a guard with an exception handler of its own: a fault in
//! the game's code stops the menu's work with a log line.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, EXCEPTION_RECORD, FlushInstructionCache, RtlUnwindEx,
};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READWRITE, PAGE_GUARD,
    PAGE_NOACCESS, VirtualAlloc, VirtualProtect, VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

pub mod handling;
pub mod stance;
pub mod wheels;
pub mod carvol;
pub mod smoke;
pub mod assists;
pub mod abs_probe;
pub mod enginesnd;
mod engine_sounds;
mod speedcheck;

/// The PE timestamp of game build 1.0.2.1 (Xbox Series), the only one the
/// offsets below are for.
const BUILD: u32 = 1_794_606_036;

/// A native: its id and its handler's offset in 1.0.2.1.
#[derive(Clone, Copy)]
struct Native {
    name: &'static str,
    id: u64,
    rva: usize,
}

macro_rules! natives {
    ($($konst:ident = $name:literal, $id:literal, $rva:literal;)*) => {
        $(const $konst: Native = Native { name: $name, id: $id, rva: $rva };)*
        const ALL: &[Native] = &[$($konst),*];
    };
}

natives! {
    PLAYER_PED_ID = "PLAYER_PED_ID", 0x6471_F11F_F69D_8A77, 0x450_4480;
    GET_ENTITY_MODEL = "GET_ENTITY_MODEL", 0x6DEF_2C9A_2589_560C, 0x3C0_A460;
    GET_ENTITY_SPEED = "GET_ENTITY_SPEED", 0x5ACC_207E_0494_5AEF, 0x3C0_A900;
    GET_VEHICLE_CONTROL_INPUT = "VI_GET_VEHICLE_CONTROL_INPUT", 0x2FB1_02F5_2A8C_C950, 0x382_6A10;
    // The tune's (larp_hle::vehmenu): handler places checked against the ids in the image.
    GET_VEHICLE_PED_IS_USING = "GET_VEHICLE_PED_IS_USING", 0xE5D1_5782_9F6B_52FE, 0x4BF_5050;
    IS_PED_SITTING_IN_ANY_VEHICLE = "IS_PED_SITTING_IN_ANY_VEHICLE", 0x1246_0107_7D95_5A79, 0x4BF_6260;
    IS_PED_ON_FOOT = "IS_PED_ON_FOOT", 0x4C80_A64D_FE01_1982, 0x4BD_1280;
    GET_PED_IN_VEHICLE_SEAT = "GET_PED_IN_VEHICLE_SEAT", 0x8F49_AC99_44BF_22DD, 0x4A8_5110;
    SET_VEHICLE_CHEAT_POWER_INCREASE = "SET_VEHICLE_CHEAT_POWER_INCREASE", 0xAD41_E5E7_3182_066B, 0x4A9_2630;
    MODIFY_VEHICLE_TOP_SPEED = "MODIFY_VEHICLE_TOP_SPEED", 0x8B35_3295_CA52_6C73, 0x4A8_BE20;
    GET_VEHICLE_ESTIMATED_MAX_SPEED = "GET_VEHICLE_ESTIMATED_MAX_SPEED", 0x6EAD_60F4_01AD_0CBB, 0x4A8_66B0;
    // Burnout smoke (`smoke`): ids checked against their handlers' cold blocks.
    REQUEST_NAMED_PTFX_ASSET = "REQUEST_NAMED_PTFX_ASSET", 0x43F2_B170_0D4D_CAC4, 0x446_9F80;
    HAS_NAMED_PTFX_ASSET_LOADED = "HAS_NAMED_PTFX_ASSET_LOADED", 0x6EC7_0A29_9A44_8D0D, 0x446_9640;
    USE_PARTICLE_FX_ASSET = "USE_PARTICLE_FX_ASSET", 0x3DCB_22ED_5EF2_4F80, 0x3C1_8490;
    START_PTFX_LOOPED_ON_BONE = "_0x4F8D9BFB6F7973B3 (start looped ptfx on entity bone)", 0x4F8D_9BFB_6F79_73B3, 0x3C1_6F00;
    START_PTFX_LOOPED_AT_COORD = "_0x98DF1D7AC33CD18C (start looped ptfx at coord)", 0x98DF_1D7A_C33C_D18C, 0x3C1_6E50;
    SET_PARTICLE_FX_LOOPED_EVOLUTION = "SET_PARTICLE_FX_LOOPED_EVOLUTION", 0x4F05_327F_C98B_0C76, 0x3C1_8130;
    SET_PARTICLE_FX_LOOPED_SCALE = "SET_PARTICLE_FX_LOOPED_SCALE", 0x672F_6C48_E561_E3F2, 0x3C1_82B0;
    STOP_PARTICLE_FX_LOOPED = "STOP_PARTICLE_FX_LOOPED", 0xF774_ECC4_DD68_F0C5, 0x3C1_7540;
    GET_ENTITY_BONE_INDEX_BY_NAME = "GET_ENTITY_BONE_INDEX_BY_NAME", 0x3893_EDB1_4535_7016, 0x3C0_9B00;
    GET_WORLD_POSITION_OF_ENTITY_BONE = "GET_WORLD_POSITION_OF_ENTITY_BONE", 0xCB97_E35A_7D30_5AF1, 0x3C0_CCF0;
    // Puts the car back on its wheels after a part that changes its height (a suspension item).
    SET_VEHICLE_ON_GROUND_PROPERLY = "SET_VEHICLE_ON_GROUND_PROPERLY", 0xFE1F_80AD_8D9C_CCDA, 0x4A9_4020;
}

// The speedometer's visibility natives (VISE, build 1.0.2.1). They are checked on their own, so a
// different handler shape only leaves that check off instead of the whole menu.
const IS_GAMEPLAY_CAM_RENDERING: Native = Native {
    name: "IS_GAMEPLAY_CAM_RENDERING",
    id: 0xB7CB_1BED_799F_158E,
    rva: 0x03CD_4260,
};
const IS_SCREEN_FADED_OUT: Native = Native {
    name: "IS_SCREEN_FADED_OUT",
    id: 0x20D0_07B8_0AB8_D37F,
    rva: 0x03CD_4910,
};
const IS_SCREEN_FADED_IN: Native = Native {
    name: "IS_SCREEN_FADED_IN",
    id: 0x0430_B50D_C806_5BD9,
    rva: 0x03CD_48C0,
};
const IS_CUTSCENE_PLAYING: Native = Native {
    name: "_IS_CUTSCENE_PLAYING",
    id: 0x5729_0336_25ED_A6F2,
    rva: 0x04BF_56C0,
};
const BUSYSPINNER_IS_ON: Native = Native {
    name: "BUSYSPINNER_IS_ON",
    id: 0x209E_C5DE_7DC4_084E,
    rva: 0x044C_0070,
};
const VISIBILITY_NATIVES: [Native; 5] = [
    IS_GAMEPLAY_CAM_RENDERING,
    IS_SCREEN_FADED_OUT,
    IS_SCREEN_FADED_IN,
    IS_CUTSCENE_PLAYING,
    BUSYSPINNER_IS_ON,
];
/// Which of [`VISIBILITY_NATIVES`] had their id in the handler's code (a bit each).
static VIS_OK: AtomicU32 = AtomicU32::new(0);
/// `bool Hud_PauseOrShopMenuShown()` (DriveHUD's site for build 1.0.2.1) and its first bytes.
const HUD_PAUSE_OR_SHOP_MENU: usize = 0x0278_99B0;
const HUD_PAUSE_HEAD: [u8; 32] = [
    0x56, 0x48, 0x83, 0xec, 0x20, 0xe8, 0x86, 0xf1, 0x73, 0x02, 0xe8, 0x91, 0xf1, 0x73, 0x02, 0x0f,
    0xb7, 0x50, 0x28, 0x48, 0x8b, 0x48, 0x20, 0x41, 0xb8, 0xd2, 0x6a, 0xc4, 0x01, 0x48, 0x89, 0xc6,
];
static PAUSE_MENU_OK: AtomicBool = AtomicBool::new(false);
/// The game's pause / full-map bytes and timer (DriveHUD's offsets for build 1.0.2.1).
const PAUSED_BY_PLAYER: usize = 0x0ABB_E2E0;
const PAUSED_BY_MENU: usize = 0x0ABB_E2E1;
/// `g_bPlayerSwitchInProgress`: not 0 while a protagonist swap runs (VISE, build 1.0.2.1).
const PLAYER_SWITCH_IN_PROGRESS: usize = 0x0A95_15A0;
const GAME_TIMER: usize = 0x0ABB_EF40;
const DRAW_LIST_LOCK: usize = 0x074F_7688;
const DRAW_LIST: usize = 0x074F_76A8;
const MOVIE_COMPONENT_VTABLE: usize = 0x061B_4FA0;
const MOVIE_NAME: usize = 184;
const LOCK_ENTER: usize = 0x0000_4B40;
const LOCK_LEAVE: usize = 0x04D9_DAB0;

/// PLAYER_PED_ID's handler's first 14 bytes (`push rsi; push rdi; push rbx;
/// sub rsp, 30h; cmp dword [rcx+10h], 0; mov rsi, rcx`), position
/// independent, replaced by the jump to [`player_ped_id`].
const PLAYER_PED_ID_PROLOGUE: [u8; 14] = [
    0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x30, 0x83, 0x79, 0x10, 0x00, 0x48, 0x89, 0xce,
];

static BASE: AtomicUsize = AtomicUsize::new(0);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static TICKING: AtomicBool = AtomicBool::new(false);
/// Where the last fault caught by the guard was.
static FAULT_AT: AtomicUsize = AtomicUsize::new(0);

/// Clears [`TICKING`] on every exit, including a Rust unwind out of the hook.
struct Ticking;

impl Drop for Ticking {
    fn drop(&mut self) {
        TICKING.store(false, Ordering::Release);
    }
}

// The guard: `larp_route_guard(f, a, b, out)` calls `f(a, b)`, stores its
// rax in `*out` and returns 0; an exception in `f` that nothing below
// handles reaches `larp_route_except`, which unwinds to the landing with
// the exception code in eax (what `__try`/`__except` does in C).
std::arch::global_asm!(
    ".globl larp_route_guard",
    ".globl larp_route_landing",
    ".def larp_route_guard",
    ".scl 2",
    ".type 32",
    ".endef",
    ".seh_proc larp_route_guard",
    "larp_route_guard:",
    "push rbx",
    ".seh_pushreg rbx",
    "sub rsp, 32",
    ".seh_stackalloc 32",
    ".seh_endprologue",
    ".seh_handler larp_route_except, @except",
    "mov rbx, r9",
    "mov rax, rcx",
    "mov rcx, rdx",
    "mov rdx, r8",
    "call rax",
    "mov qword ptr [rbx], rax",
    "xor eax, eax",
    "larp_route_landing:",
    "add rsp, 32",
    "pop rbx",
    "ret",
    ".seh_endproc",
);

unsafe extern "system" {
    fn larp_route_guard(f: usize, a: usize, b: usize, out: *mut u64) -> u32;
    fn larp_route_landing();
}

/// The guard's exception handler (an x64 language handler).
#[unsafe(no_mangle)]
unsafe extern "system" fn larp_route_except(
    record: *mut EXCEPTION_RECORD,
    frame: *mut core::ffi::c_void,
    context: *mut CONTEXT,
    _dispatcher: *mut core::ffi::c_void,
) -> i32 {
    // EXCEPTION_UNWINDING | EXCEPTION_EXIT_UNWIND | EXCEPTION_TARGET_UNWIND
    // | EXCEPTION_COLLIDED_UNWIND: an unwind passing through, not ours to take.
    const UNWIND: u32 = 0x66;
    // SAFETY: the system passes the exception being dispatched.
    let (flags, code, at) = unsafe {
        (
            (*record).ExceptionFlags,
            (*record).ExceptionCode as u32,
            (*record).ExceptionAddress as usize,
        )
    };
    if flags & UNWIND != 0 {
        return 1; // ExceptionContinueSearch
    }
    FAULT_AT.store(at, Ordering::Relaxed);
    // SAFETY: unwinds to the guard's own frame (`frame` is its establisher
    // frame) and resumes at its landing with the code as its result, as
    // `__C_specific_handler` does for `__except`. Does not return.
    unsafe {
        RtlUnwindEx(
            frame,
            larp_route_landing as *const core::ffi::c_void,
            record,
            code as usize as *const core::ffi::c_void,
            context,
            std::ptr::null(),
        );
    }
    1
}

/// A fault in a guarded call: the exception code.
#[derive(Clone, Copy, Debug)]
struct Fault(u32);

/// Calls `f(a, b)` under the guard.
///
/// # Safety
/// `f` is a function taking two integer arguments, callable here.
unsafe fn guarded(f: usize, a: usize, b: usize) -> Result<u64, Fault> {
    let mut out = 0u64;
    // SAFETY: forwarded from the caller; `out` lives across the call.
    match unsafe { larp_route_guard(f, a, b, &mut out) } {
        0 => Ok(out),
        code => Err(Fault(code)),
    }
}

/// Calls `f(a, b, c)` under the guard (through a two-argument trampoline of ours).
///
/// # Safety
/// `f` is a function taking three integer arguments, callable here.
unsafe fn guarded3(f: usize, a: usize, b: usize, c: usize) -> Result<u64, Fault> {
    struct Args {
        f: usize,
        a: usize,
        b: usize,
        c: usize,
    }
    unsafe extern "system" fn trampoline(args: *const Args, _: usize) -> u64 {
        // SAFETY: the caller's promise, forwarded: `f` takes three integer arguments.
        unsafe {
            let a = &*args;
            std::mem::transmute::<usize, unsafe extern "system" fn(usize, usize, usize) -> u64>(a.f)(a.a, a.b, a.c)
        }
    }
    let args = Args { f, a, b, c };
    // SAFETY: the trampoline takes two integer arguments; `args` lives across the call.
    unsafe { guarded(trampoline as *const () as usize, &args as *const Args as usize, 0) }
}

/// What a native handler is given.
#[repr(C)]
struct NativeContext {
    args: *mut u64,
    ret: *mut u64,
    argc: i32,
    retc: i32,
}

/// The id the handler at `at` writes in its cold block, if it has the
/// usual shape.
///
/// # Safety
/// `at` and the 0x50 bytes after it are mapped code in the image of `size`
/// bytes at `base`; its cold block is checked separately before it is read.
unsafe fn handler_id(base: usize, size: usize, at: usize) -> Option<u64> {
    let image_end = base.checked_add(size)?;
    if at < base || at.checked_add(0x50)? > image_end {
        return None;
    }
    // SAFETY: as the caller promises, and checked above.
    let code = unsafe { std::slice::from_raw_parts(at as *const u8, 0x50) };
    let o = code
        .windows(4)
        .position(|w| w == [0x83, 0x79, 0x10, 0x00])?;
    let mut cold = None;
    for k in o + 4..(o + 16).min(code.len() - 6) {
        if code[k] == 0x78 {
            cold = Some(at as isize + k as isize + 2 + code[k + 1] as i8 as isize);
            break;
        }
        if code[k] == 0x0f && code[k + 1] == 0x88 {
            let rel = i32::from_le_bytes([code[k + 2], code[k + 3], code[k + 4], code[k + 5]]);
            cold = Some(at as isize + k as isize + 6 + rel as isize);
            break;
        }
    }
    let cold = cold? as usize;
    if cold < base || cold.checked_add(24)? > image_end {
        return None;
    }
    let mut block = [0u8; 24];
    if !read_bytes(cold as u64, &mut block) {
        return None;
    }
    (0..14)
        .find(|&k| matches!(block[k], 0x48 | 0x49) && (0xb8..=0xbf).contains(&block[k + 1]))
        .map(|k| {
            let mut id = [0u8; 8];
            id.copy_from_slice(&block[k + 2..k + 10]);
            u64::from_le_bytes(id)
        })
}

/// Whether the handler at `rva` carries `id` in its code (a looser check than [`handler_id`], for the
/// optional visibility natives: a different shape only turns that check off).
///
/// # Safety
/// The image of `size` bytes at `base` is mapped.
unsafe fn native_has_hash(base: usize, size: usize, rva: usize, id: u64) -> bool {
    if rva.checked_add(0x100).is_none_or(|end| end > size) {
        return false;
    }
    // SAFETY: inside the mapped image (checked above).
    let code = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, 0x100) };
    let needle = id.to_le_bytes();
    code.windows(8).any(|w| w == needle)
}

/// Calls a native: `args` its cells; the first result cells back.
fn call(n: Native, args: &[u64]) -> Result<[u64; 4], RouteError> {
    let base = BASE.load(Ordering::Relaxed);
    let handler = if n.id == PLAYER_PED_ID.id {
        TRAMPOLINE.load(Ordering::Relaxed)
    } else {
        base + n.rva
    };
    let mut cells = [0u64; 32];
    cells[..args.len()].copy_from_slice(args);
    let mut ret = [0u64; 16];
    let mut ctx = NativeContext {
        args: cells.as_mut_ptr(),
        ret: ret.as_mut_ptr(),
        argc: args.len() as i32,
        retc: 4,
    };
    // SAFETY: a handler checked at start to be this native's; the context
    // and its cells live across the call.
    unsafe { guarded(handler, &mut ctx as *mut NativeContext as usize, 0) }
        .map_err(|fault| RouteError { native: n.name, fault })?;
    Ok([ret[0], ret[1], ret[2], ret[3]])
}

/// Why a step of the menu's work failed: a fault caught in one of the game's natives.
#[derive(Debug)]
struct RouteError {
    native: &'static str,
    fault: Fault,
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Fault(code) = self.fault;
        write!(
            f,
            "{} faulted (exception {code:#010x} at {:#x})",
            self.native,
            FAULT_AT.load(Ordering::Relaxed)
        )
    }
}

type Step<T> = Result<T, RouteError>;

/// A script entity reference (two cells); all zero is none.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Entity([u64; 2]);

impl Entity {
    fn valid(self) -> bool {
        self.0 != [0, 0]
    }
}

fn f(v: f32) -> u64 {
    u64::from(v.to_bits())
}

fn int(v: i32) -> u64 {
    u64::from(v as u32)
}

fn flag(v: bool) -> u64 {
    u64::from(v)
}

/// A vector: x and y in the first cell, z in the second.
fn vector(x: f32, y: f32, z: f32) -> [u64; 2] {
    [f(x) | f(y) << 32, f(z)]
}

fn player() -> Step<Entity> {
    let r = call(PLAYER_PED_ID, &[])?;
    Ok(Entity([r[0], r[1]]))
}

fn vehicle_of(ped: Entity) -> Step<Entity> {
    let r = call(GET_VEHICLE_PED_IS_USING, &[ped.0[0], ped.0[1], 0])?;
    Ok(Entity([r[0], r[1]]))
}

/// Whether `len` bytes at `at` are committed and writable (read-write, write-copy, or the execute forms).
fn writable(at: u64, len: usize) -> bool {
    if !readable(at, len) {
        return false;
    }
    let mut page = at & !0xfff;
    while page < at + len as u64 {
        // SAFETY: a plain struct, all zero is valid.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: a query about an address; `info` is ours.
        let got = unsafe { VirtualQuery(page as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) };
        // PAGE_READWRITE 0x04, PAGE_WRITECOPY 0x08, PAGE_EXECUTE_READWRITE 0x40, PAGE_EXECUTE_WRITECOPY 0x80.
        if got == 0 || info.Protect & 0xcc == 0 {
            return false;
        }
        page += 0x1000;
    }
    true
}

thread_local! {
    /// Pages this thread already found readable: `VirtualQuery` is slow in this process (tens of ms when it
    /// stalls), and the tick paths read a few fields of the same car every look. Cleared when the car or its
    /// parts are replaced (`forget_readable_pages`), so nothing stale is trusted across a rebuild.
    static READABLE_PAGES: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
}

/// Forgets the pages known readable on this thread: a car change or a rebuild of its parts.
pub(super) fn forget_readable_pages() {
    READABLE_PAGES.with(|pages| pages.borrow_mut().clear());
}

fn query_readable(page: u64) -> bool {
    // SAFETY: a plain struct, all zero is valid.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a query about an address; `info` is ours.
    let got = unsafe {
        VirtualQuery(
            page as *const _,
            &mut info,
            size_of::<MEMORY_BASIC_INFORMATION>(),
        )
    };
    got != 0
        && info.State == MEM_COMMIT
        && info.Protect & (PAGE_GUARD | PAGE_NOACCESS) == 0
        && (info.Protect & 0xee) != 0
}

fn readable(at: u64, len: usize) -> bool {
    if at < 0x10000 || at.checked_add(len as u64).is_none() {
        return false;
    }
    let mut page = at & !0xfff;
    while page < at + len as u64 {
        let known = READABLE_PAGES.with(|pages| pages.borrow().contains(&page));
        if !known {
            if !query_readable(page) {
                return false;
            }
            READABLE_PAGES.with(|pages| {
                let mut pages = pages.borrow_mut();
                if pages.len() >= 512 {
                    pages.clear();
                }
                pages.push(page);
            });
        }
        page += 0x1000;
    }
    true
}

#[repr(C)]
struct CopyArg {
    dst: *mut u8,
    len: usize,
}

unsafe extern "system" fn guarded_copy(src: usize, arg: usize) -> u64 {
    // SAFETY: `arg` is the live CopyArg of the read_bytes frame below.
    let arg = unsafe { &*(arg as *const CopyArg) };
    let mut i = 0;
    while i < arg.len {
        // SAFETY: the guard catches a fault on `src`; `dst` is the caller's live buffer of `len`.
        unsafe { *arg.dst.add(i) = *(src as *const u8).add(i) };
        i += 1;
    }
    0
}

/// A value of the game's memory, if readable: a guarded copy, so an unmapped address faults into the
/// guard instead of needing a `VirtualQuery` first (`VirtualQuery` can take milliseconds in this process).
fn read<T: Copy>(at: u64) -> Option<T> {
    if at < 0x10000 {
        return None;
    }
    let mut out = std::mem::MaybeUninit::<T>::uninit();
    // SAFETY: `out` is ours, and is only initialized by a successful guarded copy.
    let dst = unsafe { std::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut u8, size_of::<T>()) };
    read_bytes(at, dst).then(|| unsafe { out.assume_init() })
}

fn read_bytes(at: u64, out: &mut [u8]) -> bool {
    if at < 0x10000 || at.checked_add(out.len() as u64).is_none() {
        return false;
    }
    let arg = CopyArg { dst: out.as_mut_ptr(), len: out.len() };
    // SAFETY: the guarded copy either fills `out` or unwinds with a caught fault.
    unsafe { guarded(guarded_copy as *const () as usize, at as usize, &arg as *const CopyArg as usize).is_ok() }
}

// ---------------------------------------------------------------------------
// The tick
// ---------------------------------------------------------------------------

/// In front of PLAYER_PED_ID's handler.
unsafe extern "system" fn player_ped_id(ctx: *mut NativeContext) {
    // SAFETY: the game passes its native context.
    let query = unsafe { (*ctx).argc } < 0;
    if !query
        && VEH_HOOKED.load(Ordering::Relaxed)
        && TICKING
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    {
        let _ticking = Ticking;
        if std::panic::catch_unwind(veh_tick).is_err() {
            tracing::warn!("vehicle menu: a step panicked");
        }
    }
    let original = TRAMPOLINE.load(Ordering::Relaxed);
    // SAFETY: the trampoline runs the handler's displaced head, then the
    // rest of it, with the game's context.
    unsafe {
        std::mem::transmute::<usize, unsafe extern "system" fn(*mut NativeContext)>(original)(ctx)
    };
}

/// Hooks PLAYER_PED_ID's handler when the menu is on (`HORIZON_VEH_MENU=0`: off).
/// On another game build, or with a handler not as expected, the menu's work
/// is left off (the title then runs without a tune).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs
/// yet.
pub unsafe fn apply_asked(base: usize, size: usize) {
    // The vehicle menu (larp_hle::vehmenu) runs from the same hook; HORIZON_VEH_MENU=0 leaves it off.
    let menu = std::env::var("HORIZON_VEH_MENU").map_or(true, |v| v.trim() != "0");
    if !menu {
        return;
    }
    let give_up = |why: &str| tracing::warn!("vehicle menu: off: {why}");
    // The PE header's timestamp.
    let stamp = (|| {
        let pe = base as u64 + u64::from(read::<u32>(base as u64 + 0x3c)?);
        read::<u32>(pe + 8)
    })();
    if stamp != Some(BUILD) {
        return give_up("the menu knows game build 1.0.2.1 only");
    }
    for n in ALL {
        if n.rva + 0x100 > size {
            return give_up("a native handler is outside the image");
        }
        // SAFETY: inside the mapped image (checked above); handler_id checks
        // the cold block it follows is inside the image too.
        let id = unsafe { handler_id(base, size, base + n.rva) };
        if id != Some(n.id) {
            return give_up(&format!("{} is not where 1.0.2.1 has it", n.name));
        }
    }
    assists::check(base, size);
    let at = base + PLAYER_PED_ID.rva;
    // SAFETY: inside the mapped image (checked above).
    let head = unsafe { std::slice::from_raw_parts(at as *const u8, PLAYER_PED_ID_PROLOGUE.len()) };
    if head != PLAYER_PED_ID_PROLOGUE {
        return give_up("PLAYER_PED_ID's handler is already changed (another hook?)");
    }
    let jump = |to: usize| -> [u8; 14] {
        let mut j = [0xff, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        j[6..].copy_from_slice(&(to as u64).to_le_bytes());
        j
    };
    // SAFETY: a fresh page of our own for the trampoline.
    let trampoline = unsafe {
        VirtualAlloc(
            std::ptr::null(),
            64,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        )
    }
    .cast::<u8>();
    if trampoline.is_null() {
        return give_up("no memory for the hook");
    }
    // SAFETY: our page: the displaced head, then a jump back after it.
    unsafe {
        std::ptr::copy_nonoverlapping(head.as_ptr(), trampoline, head.len());
        let back = jump(at + head.len());
        std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline.add(head.len()), back.len());
    }
    BASE.store(base, Ordering::Relaxed);
    TRAMPOLINE.store(trampoline as usize, Ordering::Relaxed);
    let patch = jump(player_ped_id as unsafe extern "system" fn(*mut NativeContext) as usize);
    let mut old = 0;
    // SAFETY: the handler's head (checked above), made writable for the
    // write and put back; nothing of the image runs yet.
    unsafe {
        if VirtualProtect(
            at as *const _,
            patch.len(),
            PAGE_EXECUTE_READWRITE,
            &mut old,
        ) == 0
        {
            return give_up(&format!(
                "the handler would not become writable (error {})",
                GetLastError()
            ));
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, patch.len());
        VirtualProtect(at as *const _, patch.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, patch.len());
    }
    VEH_HOOKED.store(true, Ordering::Relaxed);
    tracing::info!(
        natives = ALL.len(),
        "vehicle menu: natives checked, the tune runs from the game's script tick"
    );
    // SAFETY: the image checked above (build 1.0.2.1, natives where it has them).
    unsafe { handling::install_gearbox_hook(base, size) };
    // SAFETY: as above.
    unsafe { handling::check_live(base, size) };
    // The ABS probe is installed always (the bytes are checked first and it is skipped when they
    // do not match): its sampling is switched on only while the speedometer is on, so the HUD can
    // still be turned on mid-session and light the ABS badge.
    // SAFETY: the image checked above.
    unsafe { abs_probe::install_hook(base, size) };
    let mut vis = 0u32;
    for (i, n) in VISIBILITY_NATIVES.iter().enumerate() {
        // SAFETY: inside the mapped image (checked above).
        if unsafe { native_has_hash(base, size, n.rva, n.id) } {
            vis |= 1 << i;
        }
    }
    VIS_OK.store(vis, Ordering::Relaxed);
    let pause_ok = base
        .checked_add(HUD_PAUSE_OR_SHOP_MENU)
        .and_then(|at| at.checked_add(HUD_PAUSE_HEAD.len()).map(|end| (at, end)))
        .is_some_and(|(at, end)| {
            end <= base + size && {
                // SAFETY: inside the mapped image (checked above).
                let head = unsafe { std::slice::from_raw_parts(at as *const u8, HUD_PAUSE_HEAD.len()) };
                head == HUD_PAUSE_HEAD
            }
        });
    PAUSE_MENU_OK.store(pause_ok, Ordering::Relaxed);
    tracing::info!(mask = format!("{vis:#x}"), pause_menu = pause_ok, "vehicle menu: visibility natives checked");
}

// ---------------------------------------------------------------------------
// The vehicle menu's tune (larp_hle::vehmenu)
// ---------------------------------------------------------------------------

/// The menu's tune for the player's vehicle: an engine power multiplier and metres a second of top speed
/// added (applied to each vehicle the player sits in, once a change).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tune {
    pub power: f32,
    pub top_speed_add: f32,
}

static TUNE: Mutex<(Tune, u64)> = Mutex::new((Tune { power: 1.0, top_speed_add: 0.0 }, 0));
/// When the tune last changed: it is applied once it has held still this long (holding Right in the menu
/// changed it many times a second, and each was applied: 2026-12-07 a crash seconds after).
static TUNE_AT: Mutex<Option<Instant>> = Mutex::new(None);
const TUNE_SETTLE: Duration = Duration::from_millis(700);
/// What each vehicle was last given, so each native is called only when its own value changes.
static GIVEN: Mutex<Option<(Entity, Tune)>> = Mutex::new(None);
/// The vehicle the tune was last applied to, with the tune's change number; and the vehicle's own top
/// speed (m/s, read before any tune) with the vehicle it is for.
static TUNED: Mutex<Option<(Entity, u64)>> = Mutex::new(None);
static BASE_TOP: Mutex<Option<(Entity, f32)>> = Mutex::new(None);
/// The player's vehicle's own top speed (bits; 0: none), published for the menu's look, which runs on the
/// present thread every key repeat and must not wait on this table.
static BASE_TOP_BITS: AtomicU32 = AtomicU32::new(0);
/// The player's vehicle's model key (`GET_ENTITY_MODEL`), read with its top speed.
static MODEL: AtomicU64 = AtomicU64::new(0);
/// Whether the player sits in a vehicle, as the last idle look saw it.
static IN_CAR: AtomicBool = AtomicBool::new(false);

/// Sets the tune (applied at the next idle look to the vehicle the player sits in, and to each later one).
pub fn set_tune(t: Tune) {
    let mut tune = TUNE.lock().unwrap_or_else(|e| e.into_inner());
    if tune.0 != t {
        *tune = (t, tune.1 + 1);
        *TUNE_AT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

/// The player's vehicle's model key, while it sits in one (as the vehicle menu's list keys models).
pub fn vehicle_model() -> Option<u64> {
    vehicle_speed()?;
    if BASE_TOP_BITS.load(Ordering::Relaxed) == 0 {
        return None;
    }
    Some(MODEL.load(Ordering::Relaxed)).filter(|&m| m != 0)
}

/// Whether the player sits in a vehicle (as the idle look last saw).
/// Whether the native ABS is currently clamping a wheel's brake force (the HUD's ABS badge).
pub fn abs_active() -> bool {
    abs_probe::active()
}

pub fn in_vehicle() -> bool {
    IN_CAR.load(Ordering::Relaxed)
}

/// The player's vehicle's own top speed (m/s, as the game estimates it before any tune), while it sits in one.
pub fn vehicle_top_speed() -> Option<f32> {
    vehicle_speed()?;
    match BASE_TOP_BITS.load(Ordering::Relaxed) {
        0 => None,
        bits => Some(f32::from_bits(bits)),
    }
}

/// The tune onto `v` if it changed or `v` is new; its own top speed read first, before anything is applied.
fn apply_tune(v: Entity) {
    {
        let mut base = BASE_TOP.lock().unwrap_or_else(|e| e.into_inner());
        if base.is_none_or(|b| b.0 != v) {
            let top = call(GET_VEHICLE_ESTIMATED_MAX_SPEED, &[v.0[0], v.0[1]]).map(|r| f32::from_bits(r[0] as u32));
            let model = call(GET_ENTITY_MODEL, &[v.0[0], v.0[1]]).map(|r| r[0]).unwrap_or(0);
            match top {
                Ok(top) if top.is_finite() && top > 0.0 => {
                    tracing::info!(model = format!("{model:#018x}"), top_speed_mps = top, "vehicle menu: the player's vehicle");
                    *base = Some((v, top));
                    BASE_TOP_BITS.store(top.to_bits(), Ordering::Relaxed);
                    MODEL.store(model, Ordering::Relaxed);
                }
                _ => {
                    *base = None;
                    BASE_TOP_BITS.store(0, Ordering::Relaxed);
                    return;
                }
            }
        }
    }
    if TUNE_AT.lock().unwrap_or_else(|e| e.into_inner()).is_some_and(|t| t.elapsed() < TUNE_SETTLE) {
        return;
    }
    let (tune, number) = *TUNE.lock().unwrap_or_else(|e| e.into_inner());
    let mut tuned = TUNED.lock().unwrap_or_else(|e| e.into_inner());
    if *tuned == Some((v, number)) {
        return;
    }
    *tuned = Some((v, number));
    let mut given = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    // A vehicle given nothing yet stands at the game's own: x1, +0.
    let before = given.filter(|g| g.0 == v).map_or(Tune { power: 1.0, top_speed_add: 0.0 }, |g| g.1);
    if before == tune {
        return;
    }
    *given = Some((v, tune));
    let base = BASE_TOP.lock().unwrap_or_else(|e| e.into_inner()).map_or(0.0, |b| b.1);
    // The top speed modifier is a percentage of the vehicle's own.
    let percent = if base > 0.0 { tune.top_speed_add / base * 100.0 } else { 0.0 };
    let [a, b] = v.0;
    // Engine power is written by the assists' fast tick, the single writer of
    // SET_VEHICLE_CHEAT_POWER_INCREASE: it composes the tune with traction control, and that native
    // takes an increase over stock (0.0 = 1x), not a multiplier.
    let top = (before.top_speed_add != tune.top_speed_add).then(|| call(MODIFY_VEHICLE_TOP_SPEED, &[a, b, f(percent)]).is_ok());
    tracing::info!(power = tune.power, top_speed_add_mps = tune.top_speed_add, percent, top_set = ?top, "vehicle menu: tune applied");
}

/// The player's vehicle, while it sits in one: the game must say both that the player sits in a vehicle
/// (IS_PED_SITTING_IN_ANY_VEHICLE) and that it is not on foot (IS_PED_ON_FOOT). (GET_VEHICLE_PED_IS_USING
/// alone names the last vehicle after getting out; IS_PED_IN_ANY_VEHICLE said yes on foot too.) Each change
/// is logged with the driver's seat's answer.
fn my_vehicle() -> Step<Option<Entity>> {
    let me = player()?;
    let sitting = call(IS_PED_SITTING_IN_ANY_VEHICLE, &[me.0[0], me.0[1]])?[0] & 0xff != 0;
    let on_foot = call(IS_PED_ON_FOOT, &[me.0[0], me.0[1]])?[0] & 0xff != 0;
    let inside = sitting && !on_foot;
    static WAS: Mutex<Option<(bool, bool)>> = Mutex::new(None);
    let mut was = WAS.lock().unwrap_or_else(|e| e.into_inner());
    if *was != Some((sitting, on_foot)) {
        *was = Some((sitting, on_foot));
        let v = vehicle_of(me).unwrap_or_default();
        let driver = if v.valid() {
            call(GET_PED_IN_VEHICLE_SEAT, &[v.0[0], v.0[1], int(-1)]).map(|r| [r[0], r[1]]).unwrap_or_default()
        } else {
            [0, 0]
        };
        tracing::info!(
            sitting,
            on_foot,
            driver_is_player = driver == me.0,
            driver_first_cell_is_player = driver[0] == me.0[0],
            "vehicle menu: the player is {} a vehicle",
            if inside { "in" } else { "out of" }
        );
    }
    if !inside {
        return Ok(None);
    }
    let v = vehicle_of(me)?;
    Ok(v.valid().then_some(v))
}

/// The player's vehicle's speed (m/s, f32 bits) and when it was read (ms since [`SPEED_EPOCH`]).
static SPEED: AtomicI64 = AtomicI64::new(0);
static SPEED_AT: AtomicI64 = AtomicI64::new(i64::MIN);
static SPEED_EPOCH: OnceLock<Instant> = OnceLock::new();

pub(crate) fn since_epoch_ms() -> i64 {
    SPEED_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// The engine power multiplier the tune has given this vehicle (1.0 stock), once the tune has
/// settled and been applied to it: None while the tune is still changing, or while the vehicle has
/// not been given the current tune yet (so a new car never runs on the previous car's power).
pub(super) fn tuned_power(veh: Entity) -> Option<f32> {
    let power = TUNE.lock().unwrap_or_else(|e| e.into_inner()).0.power;
    let given = *GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    let (at, tune) = given?;
    (at == veh && tune.power == power).then_some(power)
}

/// The player's vehicle's speed, m/s, read in the last half second (none on foot).
pub fn vehicle_speed() -> Option<f32> {
    // (Never read: SPEED_AT is i64::MIN, and the difference saturates far past the half second.)
    // 1.5 s: a slow stretch of script ticks made it lapse at half a second, and the gauge blinked off.
    (since_epoch_ms().saturating_sub(SPEED_AT.load(Ordering::Relaxed)) < 1500)
        .then(|| f32::from_bits(SPEED.load(Ordering::Relaxed) as u32))
}

/// The speedometer's telemetry snapshot: published from the script tick, read by the present thread.
#[derive(Clone, Copy, Debug)]
pub struct HudTelemetry {
    pub speed_mps: f32,
    pub rpm: f32,
    pub redline: f32,
    /// -1 reverse, 0 unknown/neutral, 1.. forward gear.
    pub gear: i32,
}

static TELEM_RPM: AtomicU32 = AtomicU32::new(0);
static TELEM_REDLINE: AtomicU32 = AtomicU32::new(0);
static TELEM_GEAR: AtomicI32 = AtomicI32::new(0);
static TELEM_AT: AtomicI64 = AtomicI64::new(i64::MIN);
/// The game's own visibility checks, published from the script tick: whether the last look saw the
/// gameplay picture (not paused, faded, in a cutscene, loading or on the full map).
static GAME_VISIBLE: AtomicBool = AtomicBool::new(false);
static GAME_VIS_AT: AtomicI64 = AtomicI64::new(i64::MIN);
/// Wall time of the last visibility pass and until when it holds off after a stall: a gap past
/// [`VIS_STALL_MS`] means the script tick stopped (pause, loading), and the gauge stays hidden for
/// [`VIS_RESUME_HOLD_MS`] once the tick runs again so the first frame back does not flash it.
static VIS_LAST_AT: AtomicI64 = AtomicI64::new(i64::MIN);
static VIS_RESUME_AT: AtomicI64 = AtomicI64::new(0);
const VIS_STALL_MS: i64 = 230;
const VIS_RESUME_HOLD_MS: i64 = 65;
static GAME_TIMER_VAL: AtomicU32 = AtomicU32::new(u32::MAX);
static GAME_TIMER_AT: AtomicI64 = AtomicI64::new(i64::MIN);
/// The HUD components currently registered (hash -> component), read-only (see the game's
/// `Hud_PauseOrShopMenuShown`); logged on visibility changes to identify new overlays.
const HUD_COMPONENTS_MANAGER: usize = 0x0999_ABD8;
/// Known HUD component hashes from the manager's sorted 16-byte table (pause, shop and
/// quick-select are the entries redline's radial reads; map and photo mode were matched from the
/// log's component list).
const HUD_COMPONENT_PAUSE_MENU: u32 = 0x01C4_6AD2;
const HUD_COMPONENT_SHOP_MENU: u32 = 0x4CE0_2008;
const HUD_COMPONENT_QUICK_SELECT: u32 = 0x2C79_0E9C;
const HUD_COMPONENT_MAP: u32 = 0x8646_B488;
const HUD_COMPONENT_PHOTO_MODE: u32 = 0x4400_59D3;
/// The progress HUD (mission/challenge progress, checkpoints and timer in the bottom-right
/// corner, as `joaat("progress")`).
#[cfg(feature = "debug")]
const HUD_COMPONENT_PROGRESS: u32 = 0x40F5_7733;
/// Other registered HUD components matched by joaat hash against the game's names.
const HUD_COMPONENT_ATM: u32 = 0x81B0_0DFB;
const HUD_COMPONENT_CELLPHONE: u32 = 0xC44A_10D7;
const HUD_COMPONENT_CELLPHONE_CAMERA: u32 = 0x85F4_84DE;
const HUD_COMPONENT_CREDITS: u32 = 0xA053_BDA2;
const HUD_COMPONENT_SETTINGS_MENU: u32 = 0x7241_7E17;
const HUD_COMPONENT_LAPTOP: u32 = 0x4BE4_6800;
const HUD_COMPONENT_DRONE_OVERLAY: u32 = 0xD38D_0BCA;
const HUD_COMPONENT_READ_OVERLAY: u32 = 0xC2DA_7498;
const HUD_COMPONENT_HELP_MENU: u32 = 0xD18A_333E;
const HUD_COMPONENT_CONTENT_CARD: u32 = 0x2D2E_312F;
#[cfg(feature = "debug")]
const HUD_COMPONENT_ARCADE_GAME: u32 = 0x2326_32EB;
/// The state vtable function of the standard HUD component class (`std_state_vfn` in redline).
const HUD_COMPONENT_STATE_VFN: usize = 0x04DF_8430;
/// Until when the speedometer stays hidden after a protagonist switch was last seen: the wheel's
/// UI lingers a moment past the hold and before the switch's own state takes over.
static SWITCH_HIDDEN_UNTIL: AtomicI64 = AtomicI64::new(0);

#[cfg(feature = "debug")]
fn hud_component_hashes(base: u64) -> Vec<u32> {
    let mut out = Vec::new();
    let Some(mgr) = read::<u64>(base + HUD_COMPONENTS_MANAGER as u64) else { return out };
    if mgr == 0 {
        return out;
    }
    let Some(count) = read::<u16>(mgr + 0x28) else { return out };
    let Some(entries) = read::<u64>(mgr + 0x20) else { return out };
    if entries == 0 {
        return out;
    }
    for i in 0..(count as usize).min(96) {
        if let Some(h) = read::<u32>(entries + 16 * i as u64) {
            out.push(h);
        }
    }
    out
}

/// The registered HUD component with `hash` from the manager's sorted 16-byte table.
fn hud_component_entry(base: u64, hash: u32) -> Option<u64> {
    let mgr = read::<u64>(base + HUD_COMPONENTS_MANAGER as u64)?;
    if mgr == 0 {
        return None;
    }
    let count = read::<u16>(mgr + 0x28)? as usize;
    let entries = read::<u64>(mgr + 0x20)?;
    if entries == 0 || count == 0 || count > 4096 {
        return None;
    }
    let (mut lo, mut hi) = (0usize, count);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let h = read::<u32>(entries + 16 * mid as u64)?;
        if h < hash {
            lo = mid + 1;
        } else if h > hash {
            hi = mid;
        } else {
            return read::<u64>(entries + 16 * mid as u64 + 8);
        }
    }
    None
}

/// Whether a HUD component object is shown: standard class, state 2, not suppressed, and visible
/// bits (`vis & 2 != 0` or `vis & 1 == 0`), as redline's radial reads them.
fn hud_component_is_shown(base: u64, comp: u64) -> bool {
    if comp < 0x1_0000 || comp & 7 != 0 {
        return false;
    }
    let Some(vtbl) = read::<u64>(comp) else { return false };
    if vtbl < 0x1_0000 || vtbl & 7 != 0 {
        return false;
    }
    if read::<u64>(vtbl + 0x28) != Some(base + HUD_COMPONENT_STATE_VFN as u64) {
        return false;
    }
    if read::<u8>(comp + 0x3a) != Some(2) {
        return false;
    }
    if read::<u16>(comp + 0x38) != Some(0) {
        return false;
    }
    let vis = read::<u32>(comp + 0x34).unwrap_or(0);
    (vis & 2) != 0 || (vis & 1) == 0
}

/// Whether the registered HUD component with `hash` is shown now.
fn hud_component_shown(base: u64, hash: u32) -> bool {
    hud_component_entry(base, hash).is_some_and(|c| hud_component_is_shown(base, c))
}

/// The hashes of the registered HUD components that are shown now (for the log: identifies the
/// component behind a new overlay by comparing logs).
#[cfg(feature = "debug")]
fn hud_components_shown(base: u64) -> Vec<u32> {
    let mut out = Vec::new();
    let Some(mgr) = read::<u64>(base + HUD_COMPONENTS_MANAGER as u64) else { return out };
    if mgr == 0 {
        return out;
    }
    let Some(count) = read::<u16>(mgr + 0x28) else { return out };
    let Some(entries) = read::<u64>(mgr + 0x20) else { return out };
    if entries == 0 {
        return out;
    }
    for i in 0..(count as usize).min(96) {
        let Some(h) = read::<u32>(entries + 16 * i as u64) else { continue };
        let Some(c) = read::<u64>(entries + 16 * i as u64 + 8) else { continue };
        if hud_component_is_shown(base, c) {
            out.push(h);
        }
    }
    out
}

/// The speedometer's telemetry, while it is fresh (the script tick is still running and in a car).
pub fn hud_telemetry() -> Option<HudTelemetry> {
    let now = since_epoch_ms();
    if now.saturating_sub(TELEM_AT.load(Ordering::Relaxed)) > 300
        || now.saturating_sub(SPEED_AT.load(Ordering::Relaxed)) > 300
    {
        return None;
    }
    let redline = f32::from_bits(TELEM_REDLINE.load(Ordering::Relaxed));
    if !(1000.0..=25000.0).contains(&redline) {
        return None;
    }
    let rpm = f32::from_bits(TELEM_RPM.load(Ordering::Relaxed));
    if !rpm.is_finite() || !(0.0..=40000.0).contains(&rpm) {
        return None;
    }
    Some(HudTelemetry {
        speed_mps: f32::from_bits(SPEED.load(Ordering::Relaxed) as u32),
        rpm,
        redline,
        gear: TELEM_GEAR.load(Ordering::Relaxed),
    })
}

/// Whether the game's own checks say the driving picture is showing (and the script tick is still
/// publishing them).
pub fn hud_visible() -> bool {
    let now = since_epoch_ms();
    GAME_VISIBLE.load(Ordering::Relaxed)
        && now.saturating_sub(GAME_VIS_AT.load(Ordering::Relaxed)) < 350
}

/// Movie components whose names belong to the game's HUD layer (the minimap is drawn by `hud`).
const HUD_MOVIES: [&str; 3] = ["hud", "minimap", "generic_movie"];

fn is_hud_movie(name: &str) -> bool {
    HUD_MOVIES.contains(&name)
}

/// The movie components in the game's draw list now, with their names (read-only).
fn draw_movies(base: u64) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let lock = base + DRAW_LIST_LOCK as u64;
    if call_rva(LOCK_ENTER, lock).is_none() {
        return out;
    }
    let list = base + DRAW_LIST as u64;
    let count = read::<u32>(list + 4).unwrap_or(0).min(256) as usize;
    let items = read::<u64>(list + 8).unwrap_or(0);
    let vtable = base + MOVIE_COMPONENT_VTABLE as u64;
    if count > 0 && items != 0 {
        for i in 0..count {
            let Some(c) = read::<u64>(items + 8 * i as u64) else { continue };
            if c == 0 || read::<u64>(c) != Some(vtable) {
                continue;
            }
            let Some(at) = read::<u64>(c + MOVIE_NAME as u64) else { continue };
            if at == 0 {
                continue;
            }
            let mut buf = [0u8; 32];
            if !read_bytes(at, &mut buf) {
                continue;
            }
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            out.push((String::from_utf8_lossy(&buf[..len]).into_owned(), c as usize));
        }
    }
    let _ = call_rva(LOCK_LEAVE, lock);
    out
}

/// The game image's base address, set once the menu's hook is in (0 before).
pub(crate) fn image_base() -> u64 {
    BASE.load(Ordering::Relaxed) as u64
}

/// The movie components from the last clean-picture draw list read: (movie name, component address).
static LAST_MOVIES: Mutex<Vec<(String, u64)>> = Mutex::new(Vec::new());

pub(crate) fn movie_components() -> Vec<(String, u64)> {
    LAST_MOVIES.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// The game's movies in its draw list now (read-only); logged when the set changes, so the names
/// of full-screen UI movies can be seen in the log. Also keeps the component addresses for the
/// UI layout work.
fn movie_names_now(base: u64) -> Vec<String> {
    let movies = draw_movies(base);
    let mut names: Vec<String> = movies.iter().map(|(n, _)| n.clone()).filter(|n| !n.is_empty()).collect();
    names.sort();
    names.dedup();
    *LAST_MOVIES.lock().unwrap_or_else(|e| e.into_inner()) =
        movies.iter().map(|(n, c)| (n.clone(), *c as u64)).collect();
    #[cfg(feature = "debug")]
    {
        let joined = names.join(",");
        static LAST: Mutex<String> = Mutex::new(String::new());
        static LAST_AT: AtomicI64 = AtomicI64::new(i64::MIN);
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if *last != joined {
            let now = since_epoch_ms();
            if now.saturating_sub(LAST_AT.load(Ordering::Relaxed)) >= 1000 {
                *last = joined.clone();
                LAST_AT.store(now, Ordering::Relaxed);
                tracing::info!(movies = %joined, "horizon: game movies on screen");
            }
        }
    }
    names
}

fn call_rva(rva: usize, a: u64) -> Option<u64> {
    // SAFETY: a function of this build taking one argument, under the route's exception guard.
    unsafe { guarded(BASE.load(Ordering::Relaxed) + rva, a as usize, 0) }.ok()
}

fn vis_bool(index: usize) -> Option<bool> {
    if VIS_OK.load(Ordering::Relaxed) & (1 << index) == 0 {
        return None;
    }
    call(VISIBILITY_NATIVES[index], &[]).ok().map(|r| r[0] & 0xff != 0)
}

/// Publishes whether the game's driving picture is showing now and the readable labels of every
/// scene check that fired (shown top-right by `scene_debug`).
fn publish_visibility(now_ms: i64) -> bool {
    let last = VIS_LAST_AT.swap(now_ms, Ordering::Relaxed);
    if last != i64::MIN && now_ms.saturating_sub(last) > VIS_STALL_MS {
        VIS_RESUME_AT.store(now_ms + VIS_RESUME_HOLD_MS, Ordering::Relaxed);
    }
    #[cfg(feature = "debug")]
    let vis_at = Instant::now();
    #[cfg(feature = "debug")]
    let nat_at = Instant::now();
    let base = BASE.load(Ordering::Relaxed) as u64;
    let gameplay = vis_bool(0).unwrap_or(true);
    let faded_out = vis_bool(1).unwrap_or(false);
    let faded_in = vis_bool(2).unwrap_or(true);
    let cutscene = vis_bool(3).unwrap_or(false);
    let spinner = vis_bool(4).unwrap_or(false);
    #[cfg(feature = "debug")]
    let nat_us = nat_at.elapsed().as_micros() as u64;
    #[cfg(feature = "debug")]
    let pc_at = Instant::now();
    let pause_component = PAUSE_MENU_OK.load(Ordering::Relaxed)
        && call_rva(HUD_PAUSE_OR_SHOP_MENU, 0).is_some_and(|r| r & 0xff != 0);
    #[cfg(feature = "debug")]
    let pc_us = pc_at.elapsed().as_micros() as u64;
    let pause_menu = hud_component_shown(base, HUD_COMPONENT_PAUSE_MENU);
    let shop_menu = hud_component_shown(base, HUD_COMPONENT_SHOP_MENU);
    let pause_flags = [PAUSED_BY_PLAYER, PAUSED_BY_MENU]
        .iter()
        .any(|&off| read::<u8>(base + off as u64).is_some_and(|b| b != 0));
    let paused = pause_component || pause_menu || shop_menu || pause_flags;
    let photo_mode = hud_component_shown(base, HUD_COMPONENT_PHOTO_MODE);
    let quick_select = hud_component_shown(base, HUD_COMPONENT_QUICK_SELECT);
    #[cfg(feature = "debug")]
    let progress_ui = hud_component_shown(base, HUD_COMPONENT_PROGRESS);
    let switching_now = read::<u8>(base + PLAYER_SWITCH_IN_PROGRESS as u64).is_some_and(|b| b != 0);
    if switching_now {
        SWITCH_HIDDEN_UNTIL.store(now_ms + 400, Ordering::Relaxed);
    }
    let switching = switching_now || now_ms < SWITCH_HIDDEN_UNTIL.load(Ordering::Relaxed);
    let alive = match read::<u32>(base + GAME_TIMER as u64) {
        Some(timer) => {
            let prev_timer = GAME_TIMER_VAL.swap(timer, Ordering::Relaxed);
            if prev_timer != timer {
                GAME_TIMER_AT.store(now_ms, Ordering::Relaxed);
            }
            now_ms.saturating_sub(GAME_TIMER_AT.load(Ordering::Relaxed)) < 250
        }
        None => true,
    };
    // Every full-screen HUD component the game shows instead of the driving picture: the wheel,
    // the phone, the menus, photo mode, the map, the ATM/laptop/credits and the reading overlays.
    // The game's own component state is the accurate signal (the phone stays shown while its
    // prompts navigate, so the speedometer no longer flickers on navigation keys).
    const BLOCKING: [u32; 15] = [
        HUD_COMPONENT_QUICK_SELECT,
        HUD_COMPONENT_PAUSE_MENU,
        HUD_COMPONENT_SHOP_MENU,
        HUD_COMPONENT_PHOTO_MODE,
        HUD_COMPONENT_MAP,
        HUD_COMPONENT_ATM,
        HUD_COMPONENT_CREDITS,
        HUD_COMPONENT_SETTINGS_MENU,
        HUD_COMPONENT_LAPTOP,
        HUD_COMPONENT_DRONE_OVERLAY,
        HUD_COMPONENT_READ_OVERLAY,
        HUD_COMPONENT_HELP_MENU,
        HUD_COMPONENT_CONTENT_CARD,
        HUD_COMPONENT_CELLPHONE,
        HUD_COMPONENT_CELLPHONE_CAMERA,
    ];
    let blocking_component = BLOCKING.iter().any(|&h| hud_component_shown(base, h));
    // Reading the draw list takes the game's UI lock, which the game can hold for tens of
    // milliseconds while the picture is faded, loading or in a cutscene; only read it when the
    // picture is clean (the earlier 55 ms ticks were exactly this read during a fade/load).
    let clean_picture = gameplay && faded_in && !faded_out && !cutscene && !spinner;
    #[cfg(feature = "debug")]
    let draw_at = Instant::now();
    let movies = if clean_picture {
        movie_names_now(base)
    } else {
        Vec::new()
    };
    #[cfg(feature = "debug")]
    let draw_us = draw_at.elapsed().as_micros() as u64;
    // Anything but the HUD layer (map, phone, results, ...) covers the driving picture; the map's
    // own component is checked too, in case its movie keeps the HUD layer's name.
    let map_component = hud_component_shown(base, HUD_COMPONENT_MAP);
    let map = map_component || movies.iter().any(|n| !is_hud_movie(n));
    let visible = gameplay
        && faded_in
        && !faded_out
        && !cutscene
        && !spinner
        && !paused
        && !photo_mode
        && !quick_select
        && !blocking_component
        && !switching
        && alive
        && !map
        && now_ms >= VIS_RESUME_AT.load(Ordering::Relaxed);
    #[cfg(feature = "debug")]
    {
        static LAST_VISIBLE: AtomicBool = AtomicBool::new(false);
        if LAST_VISIBLE.swap(visible, Ordering::Relaxed) != visible {
            let components: Vec<String> =
                hud_component_hashes(base).iter().map(|h| format!("{h:08x}")).collect();
            tracing::info!(
                visible,
                gameplay,
                faded_in,
                faded_out,
                cutscene,
                spinner,
                paused,
                photo_mode,
                quick_select,
                progress_ui,
                switching,
                blocking_component,
                alive,
                map,
                map_component,
                components = %components.join(","),
                movies = %movies.join(","),
                "horizon: speedometer visibility"
            );
        }
        let active = hud_components_shown(base);
        log_active_components(&active, now_ms);

        // The readable labels of every check that fired, for the top-right readout.
        let mut labels: Vec<String> = Vec::new();
        if !gameplay {
            labels.push("非游戏镜头".to_owned());
        }
        if faded_out {
            labels.push("画面淡出".to_owned());
        }
        if !faded_in {
            labels.push("画面未淡入".to_owned());
        }
        if cutscene {
            labels.push("过场动画".to_owned());
        }
        if spinner {
            labels.push("加载转圈".to_owned());
        }
        if pause_component {
            labels.push("暂停(原生判定)".to_owned());
        }
        if pause_flags {
            labels.push("暂停标记".to_owned());
        }
        if switching {
            labels.push("切换主角".to_owned());
        }
        if !alive {
            labels.push("游戏计时停止".to_owned());
        }
        let non_hud: Vec<&str> = movies.iter().filter(|n| !is_hud_movie(n)).map(String::as_str).collect();
        if !non_hud.is_empty() {
            labels.push(format!("全屏UI电影: {}", non_hud.join(",")));
        }
        for &hash in &active {
            labels.push(format!("组件: {}", hud_component_label(hash)));
        }
        labels.extend(abs_probe::hud_lines());
        crate::scene_debug::publish_scene(labels);
    }
    #[cfg(feature = "debug")]
    {
        let total = vis_at.elapsed().as_micros() as u64;
        let rest = total.saturating_sub(nat_us + pc_us + draw_us);
        note_vis([nat_us, pc_us, draw_us, rest]);
        if total >= 10_000 {
            tracing::info!(
                total_ms = total as f64 / 1000.0,
                natives_ms = nat_us as f64 / 1000.0,
                pause_call_ms = pc_us as f64 / 1000.0,
                draw_list_ms = draw_us as f64 / 1000.0,
                rest_ms = rest as f64 / 1000.0,
                "horizon visibility: slow check"
            );
        }
    }
    GAME_VISIBLE.store(visible, Ordering::Relaxed);
    GAME_VIS_AT.store(now_ms, Ordering::Relaxed);
    visible
}

/// The readable name of a registered HUD component hash.
#[cfg(feature = "debug")]
fn hud_component_label(hash: u32) -> String {
    match hash {
        HUD_COMPONENT_PAUSE_MENU => "暂停菜单(pause_menu)".to_owned(),
        HUD_COMPONENT_SHOP_MENU => "商店菜单(shop_menu)".to_owned(),
        HUD_COMPONENT_QUICK_SELECT => "快捷轮盘(hud_quick_select)".to_owned(),
        HUD_COMPONENT_MAP => "地图(map)".to_owned(),
        HUD_COMPONENT_PHOTO_MODE => "照片模式(photo_mode)".to_owned(),
        HUD_COMPONENT_PROGRESS => "进度(progress)".to_owned(),
        HUD_COMPONENT_ATM => "自动取款机(atm)".to_owned(),
        HUD_COMPONENT_CELLPHONE => "手机(cellphone)".to_owned(),
        HUD_COMPONENT_CELLPHONE_CAMERA => "手机相机(cellphone_camera)".to_owned(),
        HUD_COMPONENT_CREDITS => "制作名单(credits)".to_owned(),
        HUD_COMPONENT_SETTINGS_MENU => "设置菜单(settings_menu)".to_owned(),
        HUD_COMPONENT_LAPTOP => "笔记本电脑(Laptop)".to_owned(),
        HUD_COMPONENT_DRONE_OVERLAY => "无人机覆盖(drone_overlay)".to_owned(),
        HUD_COMPONENT_READ_OVERLAY => "阅读覆盖(read_overlay)".to_owned(),
        HUD_COMPONENT_HELP_MENU => "帮助菜单(help_menu)".to_owned(),
        HUD_COMPONENT_CONTENT_CARD => "内容卡片(content_card)".to_owned(),
        HUD_COMPONENT_ARCADE_GAME => "街机游戏(arcade_game)".to_owned(),
        _ => format!("未知组件 0x{hash:08x}"),
    }
}

/// Logs the set of shown HUD components when it changes (at most once a second), so a new overlay
/// can be identified by its hash in the log.
#[cfg(feature = "debug")]
fn log_active_components(active: &[u32], now_ms: i64) {
    let joined: Vec<String> = active.iter().map(|h| format!("{h:08x}")).collect();
    let joined = joined.join(",");
    static LAST: Mutex<String> = Mutex::new(String::new());
    static LAST_AT: AtomicI64 = AtomicI64::new(i64::MIN);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if *last != joined && now_ms.saturating_sub(LAST_AT.load(Ordering::Relaxed)) >= 1000 {
        *last = joined.clone();
        LAST_AT.store(now_ms, Ordering::Relaxed);
        tracing::info!(active = %joined, "horizon: HUD components shown");
    }
}

/// What the menu's own per-tick work costs while a car is driven: a drive's hitches would show here.
#[cfg(feature = "debug")]
static DRIVE_TICKS: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static DRIVE_CARS: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static DRIVE_US: AtomicU64 = AtomicU64::new(0);
#[cfg(feature = "debug")]
static DRIVE_WORST: AtomicU64 = AtomicU64::new(0);
/// The worst each step of a driving tick took, so a hitch can be put on one of them.
#[cfg(feature = "debug")]
static STEP_WORST: [AtomicU64; 6] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
#[cfg(feature = "debug")]
const STEP_NAMES: [&str; 6] = ["tune", "handling", "stance", "wheels", "carvol", "fx"];
/// The other step of the script tick, outside the car's branch.
#[cfg(feature = "debug")]
static PULSE_WORST: AtomicU64 = AtomicU64::new(0);

#[cfg(feature = "debug")]
fn note_steps(us: [u64; 6]) {
    for (at, took) in us.iter().enumerate() {
        STEP_WORST[at].fetch_max(*took, Ordering::Relaxed);
    }
}

/// The unmeasured phases of a driving tick: speed/speedcheck, live telemetry, visibility check, reserve tick.
#[cfg(feature = "debug")]
static EXTRA_WORST: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
/// Inside `publish_visibility`: visibility natives, pause-menu call, draw-list lock/read, everything else.
#[cfg(feature = "debug")]
static VIS_WORST: [AtomicU64; 4] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];

#[cfg(feature = "debug")]
fn note_extra(us: [u64; 4]) {
    for (at, took) in us.iter().enumerate() {
        EXTRA_WORST[at].fetch_max(*took, Ordering::Relaxed);
    }
}

#[cfg(feature = "debug")]
fn note_vis(us: [u64; 4]) {
    for (at, took) in us.iter().enumerate() {
        VIS_WORST[at].fetch_max(*took, Ordering::Relaxed);
    }
}

/// Logs any tick that took at least 15 ms with the phase breakdown.
#[cfg(feature = "debug")]
fn log_slow_tick(total_us: u64, steps: [u64; 6], extra: [u64; 4]) {
    if total_us >= 15_000 {
        tracing::info!(
            total_ms = total_us as f64 / 1000.0,
            speed_ms = extra[0] as f64 / 1000.0,
            live_ms = extra[1] as f64 / 1000.0,
            visibility_ms = extra[2] as f64 / 1000.0,
            reserve_ms = extra[3] as f64 / 1000.0,
            tune_ms = steps[0] as f64 / 1000.0,
            handling_ms = steps[1] as f64 / 1000.0,
            stance_ms = steps[2] as f64 / 1000.0,
            wheels_ms = steps[3] as f64 / 1000.0,
            carvol_ms = steps[4] as f64 / 1000.0,
            fx_ms = steps[5] as f64 / 1000.0,
            "horizon drive: slow tick"
        );
    }
}

fn idle() {
    #[cfg(feature = "debug")]
    let at = Instant::now();
    idle_look();
    #[cfg(feature = "debug")]
    {
        let took = at.elapsed().as_micros() as u64;
        DRIVE_TICKS.fetch_add(1, Ordering::Relaxed);
        DRIVE_US.fetch_add(took, Ordering::Relaxed);
        DRIVE_WORST.fetch_max(took, Ordering::Relaxed);
        static BEAT: std::sync::Once = std::sync::Once::new();
        BEAT.call_once(|| {
            std::thread::spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(5));
                    let ticks = DRIVE_TICKS.swap(0, Ordering::Relaxed);
                    let cars = DRIVE_CARS.swap(0, Ordering::Relaxed);
                    let sum = DRIVE_US.swap(0, Ordering::Relaxed);
                    let worst = DRIVE_WORST.swap(0, Ordering::Relaxed);
                    crate::say!(
                        "drive: {ticks} ticks, {cars} in a car, our work {:.3} ms mean / {:.2} ms worst",
                        sum as f64 / ticks.max(1) as f64 / 1000.0,
                        worst as f64 / 1000.0
                    );
                    let steps: Vec<String> = STEP_NAMES
                        .iter()
                        .enumerate()
                        .map(|(at, name)| {
                            format!("{name} {:.2}", STEP_WORST[at].swap(0, Ordering::Relaxed) as f64 / 1000.0)
                        })
                        .collect();
                    crate::say!(
                        "drive steps (worst ms): {}, pulse {:.2}",
                        steps.join(", "),
                        PULSE_WORST.swap(0, Ordering::Relaxed) as f64 / 1000.0
                    );
                    crate::say!(
                        "drive phases (worst ms): speed {:.2}, live {:.2}, visibility {:.2}, reserve {:.2} | visibility parts: natives {:.2}, pause_call {:.2}, draw_list {:.2}, rest {:.2}",
                        EXTRA_WORST[0].swap(0, Ordering::Relaxed) as f64 / 1000.0,
                        EXTRA_WORST[1].swap(0, Ordering::Relaxed) as f64 / 1000.0,
                        EXTRA_WORST[2].swap(0, Ordering::Relaxed) as f64 / 1000.0,
                        EXTRA_WORST[3].swap(0, Ordering::Relaxed) as f64 / 1000.0,
                        VIS_WORST[0].swap(0, Ordering::Relaxed) as f64 / 1000.0,
                        VIS_WORST[1].swap(0, Ordering::Relaxed) as f64 / 1000.0,
                        VIS_WORST[2].swap(0, Ordering::Relaxed) as f64 / 1000.0,
                        VIS_WORST[3].swap(0, Ordering::Relaxed) as f64 / 1000.0
                    );
                }
            });
        });
    }
}

/// When the idle look last ran (fifty times a second at most).
static LOOK_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// The look's tick number: a resolve or a wheel-component lookup made in one tick is shared by every module
/// that asks for it, since each such call into the game waits on its own locks.
static TICK: AtomicU64 = AtomicU64::new(0);

/// The vehicle the look works on, and when the player got into it: a car's first moments are the game's own
/// work (streaming, the seat, the audio), and ours waits for that to be over. The game's own entry work
/// measured 208 ms of stall in the log (2026-12-22), so the window is that with margin. It runs once per car
/// entered, on no timer of its own — it is not the wheel set-up's cadence (`RESETUP_AFTER`).
static ENTERED: Mutex<Option<(Entity, Instant)>> = Mutex::new(None);
const SETTLE: Duration = Duration::from_millis(500);

/// Whether the game's own entry work has had its time on `v` (the first sight of a car is never settled).
fn settled(v: Entity, now: Instant) -> bool {
    let mut entered = ENTERED.lock().unwrap_or_else(|e| e.into_inner());
    match *entered {
        Some((car, at)) if car == v => now.duration_since(at) >= SETTLE,
        _ => {
            // A different car (or the first look after getting in): the menu waits for its values again.
            handling::leave();
            *entered = Some((v, now));
            false
        }
    }
}

/// Readable checks already made in one pass over the game's memory. Kept for call sites that want a
/// per-pass reader; the reads themselves go through the guarded copy (no `VirtualQuery`).
pub(super) struct Pages;

impl Pages {
    pub(super) fn new() -> Pages {
        Pages
    }

    /// A value of the game's memory, if readable.
    pub(super) fn rd<T: Copy>(&mut self, at: u64) -> Option<T> {
        read(at)
    }
}

/// The idle look, twenty times a second: the tune onto the player's car, and each submodule's own step.
fn idle_look() {
    let now = Instant::now();
    {
        let mut last = LOOK_AT.lock().unwrap_or_else(|e| e.into_inner());
        // The speedometer is hidden on foot: look for a vehicle at 10 Hz there and at 20 Hz in a car.
        let gap = if IN_CAR.load(Ordering::Relaxed) { 50 } else { 100 };
        if last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(gap)) {
            return;
        }
        *last = Some(now);
    }
    #[cfg(feature = "debug")]
    let tick_at = Instant::now();
    let now_ms = since_epoch_ms();
    let Ok(Some(v)) = my_vehicle() else {
        IN_CAR.store(false, Ordering::Relaxed);
        TELEM_AT.store(i64::MIN, Ordering::Relaxed);
        GAME_TIMER_VAL.store(u32::MAX, Ordering::Relaxed);
        SWITCH_HIDDEN_UNTIL.store(0, Ordering::Relaxed);
        VIS_LAST_AT.store(i64::MIN, Ordering::Relaxed);
        VIS_RESUME_AT.store(0, Ordering::Relaxed);
        handling::leave();
        speedcheck::leave();
        assists::set_car(None);
        *ENTERED.lock().unwrap_or_else(|e| e.into_inner()) = None;
        // The scene checks read the game's HUD and are only run in a car: on foot they were
        // measured at 60 ms a tick while the game was loading/driving its own UI.
        abs_probe::tick(None);
        #[cfg(feature = "debug")]
        crate::scene_debug::publish_scene(Vec::new());
        crate::ui_reserve::tick(now_ms);
        carvol::tick(None);
        smoke::tick(None, None);
        return;
    };
    IN_CAR.store(true, Ordering::Relaxed);
    TICK.fetch_add(1, Ordering::Relaxed);
    #[cfg(feature = "debug")]
    let speed_at = Instant::now();
    if let Ok(r) = call(GET_ENTITY_SPEED, &[v.0[0], v.0[1]]) {
        #[cfg(feature = "debug")]
        DRIVE_CARS.fetch_add(1, Ordering::Relaxed);
        let speed = speedcheck::tick(v, f32::from_bits(r[0] as u32), now_ms);
        SPEED.store(i64::from(speed.to_bits()), Ordering::Relaxed);
        SPEED_AT.store(since_epoch_ms(), Ordering::Relaxed);
    }
    #[cfg(feature = "debug")]
    let speed_us = speed_at.elapsed().as_micros() as u64;
    // Per step, for finding which of them eats a frame when a car is driven.
    #[cfg(feature = "debug")]
    let at = Instant::now();
    apply_tune(v);
    #[cfg(feature = "debug")]
    let tune = at.elapsed().as_micros() as u64;
    // Just in: the game's own entry work comes first, and the modules' work is spread over the looks after
    // it, one a look. The whole lot in one tick stalled the script thread for about 250 ms and left a 208 ms
    // gap in the presents, every time a car was entered (2026-12-22).
    if !settled(v, now) {
        assists::set_car(None);
        #[cfg(feature = "debug")]
        {
            let steps = [tune, 0, 0, 0, 0, 0];
            note_steps(steps);
            note_extra([speed_us, 0, 0, 0]);
            log_slow_tick(tick_at.elapsed().as_micros() as u64, steps, [speed_us, 0, 0, 0]);
        }
        return;
    }
    let car_ptr = handling::vehicle_ptr(v);
    assists::set_car(car_ptr.map(|p| (v, p)));
    // The speedometer's snapshot: live engine / gearbox readings, and the scene checks for the
    // top-right readout.
    #[cfg(feature = "debug")]
    let live_at = Instant::now();
    if let Some(live) = handling::live(v) {
        TELEM_RPM.store(live.rpm.to_bits(), Ordering::Relaxed);
        TELEM_REDLINE.store(live.redline.to_bits(), Ordering::Relaxed);
        TELEM_GEAR.store(live.gear, Ordering::Relaxed);
        TELEM_AT.store(now_ms, Ordering::Relaxed);
    }
    #[cfg(feature = "debug")]
    let live_us = live_at.elapsed().as_micros() as u64;
    abs_probe::tick(handling::vehicle_ptr(v));
    #[cfg(feature = "debug")]
    let vis_at = Instant::now();
    publish_visibility(now_ms);
    #[cfg(feature = "debug")]
    let vis_us = vis_at.elapsed().as_micros() as u64;
    #[cfg(feature = "debug")]
    let reserve_at = Instant::now();
    crate::ui_reserve::tick(now_ms);
    #[cfg(feature = "debug")]
    let reserve_us = reserve_at.elapsed().as_micros() as u64;
    static STEP: AtomicU64 = AtomicU64::new(0);
    let step = STEP.fetch_add(1, Ordering::Relaxed) % 3;
    #[cfg(feature = "debug")]
    let at = Instant::now();
    match step {
        0 => handling::tick(v),
        1 => stance::tick(v),
        _ => wheels::tick(v),
    }
    #[cfg(feature = "debug")]
    let took = at.elapsed().as_micros() as u64;
    #[cfg(feature = "debug")]
    let at = Instant::now();
    carvol::tick(Some(v));
    #[cfg(feature = "debug")]
    let carvol = at.elapsed().as_micros() as u64;
    #[cfg(feature = "debug")]
    let at = Instant::now();
    let ptr = (smoke::level() > 0 || enginesnd::active()).then_some(car_ptr).flatten();
    smoke::tick(Some(v), ptr);
    enginesnd::tick(Some(v), ptr);
    #[cfg(feature = "debug")]
    let fx = at.elapsed().as_micros() as u64;
    #[cfg(feature = "debug")]
    {
        let steps = [
            tune,
            if step == 0 { took } else { 0 },
            if step == 1 { took } else { 0 },
            if step == 2 { took } else { 0 },
            carvol,
            fx,
        ];
        let extra = [speed_us, live_us, vis_us, reserve_us];
        note_steps(steps);
        note_extra(extra);
        log_slow_tick(tick_at.elapsed().as_micros() as u64, steps, extra);
    }
}

/// The hook is in for the menu.
static VEH_HOOKED: AtomicBool = AtomicBool::new(false);

/// One step of the menu's work, on a game script thread's PLAYER_PED_ID call: the idle look.
fn veh_tick() {
    #[cfg(feature = "debug")]
    let at = Instant::now();
    carvol::pulse();
    assists::fast_tick();
    #[cfg(feature = "debug")]
    PULSE_WORST.fetch_max(at.elapsed().as_micros() as u64, Ordering::Relaxed);
    idle();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_guarded_read_reads_valid_memory_and_refuses_unmapped() {
        let value = 0x1122_3344_5566_7788u64;
        assert_eq!(read::<u64>(&value as *const u64 as u64), Some(value));
        assert_eq!(read::<u64>(0x0000_7fff_ffff_fff8), None);
    }

    #[test]
    fn vectors_take_two_cells() {
        let v = vector(1.0, 2.0, 3.0);
        assert_eq!(v[0] as u32, 1.0f32.to_bits());
        assert_eq!((v[0] >> 32) as u32, 2.0f32.to_bits());
        assert_eq!(v[1], u64::from(3.0f32.to_bits()));
        assert_eq!(int(-1), 0xffff_ffff);
    }

    #[test]
    fn a_handler_reads_the_id_in_its_cold_block() {
        let mut code = vec![0u8; 0x60];
        code[..4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
        code[4..6].copy_from_slice(&[0x0f, 0x88]);
        // js rel32 from after the six-byte instruction to 0x40.
        code[6..10].copy_from_slice(&(0x40i32 - 10).to_le_bytes());
        code[0x40..0x42].copy_from_slice(&[0x48, 0xb8]);
        let id = 0x1122_3344_5566_7788u64;
        code[0x42..0x4a].copy_from_slice(&id.to_le_bytes());
        let base = code.as_ptr() as usize;
        // SAFETY: the test's own buffer is mapped and long enough.
        assert_eq!(unsafe { handler_id(base, code.len(), base) }, Some(id));
    }

    #[test]
    fn a_short_jump_and_a_second_register_encode_the_same_id() {
        for (jump, opcode) in [
            (vec![0x78, (0x40i8 - 6) as u8], [0x48u8, 0xb8]),
            (vec![0x0f, 0x88, 0x36, 0x00, 0x00, 0x00], [0x49, 0xba]),
        ] {
            let mut code = vec![0u8; 0x60];
            code[..4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
            code[4..4 + jump.len()].copy_from_slice(&jump);
            code[0x40..0x42].copy_from_slice(&opcode);
            let id = 0x8877_6655_4433_2211u64;
            code[0x42..0x4a].copy_from_slice(&id.to_le_bytes());
            let base = code.as_ptr() as usize;
            // SAFETY: the test's own buffer is mapped and long enough.
            assert_eq!(unsafe { handler_id(base, code.len(), base) }, Some(id));
        }
    }

    #[test]
    fn a_cold_block_outside_the_image_is_refused() {
        let mut code = vec![0u8; 0x60];
        code[..4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
        code[4..6].copy_from_slice(&[0x0f, 0x88]);
        // js rel32 to 0x1000, well outside this 0x60-byte image.
        code[6..10].copy_from_slice(&(0x1000i32 - 10).to_le_bytes());
        let base = code.as_ptr() as usize;
        // SAFETY: the test's own buffer is mapped and long enough.
        assert_eq!(unsafe { handler_id(base, code.len(), base) }, None);
    }

    #[test]
    fn a_handler_without_the_usual_head_is_refused() {
        let code = vec![0u8; 0x60];
        let base = code.as_ptr() as usize;
        // SAFETY: the test's own buffer is mapped and long enough.
        assert_eq!(unsafe { handler_id(base, code.len(), base) }, None);
    }

    #[test]
    fn a_fault_in_a_guarded_call_is_caught() {
        unsafe extern "system" fn fault(_: usize, _: usize) -> u64 {
            // SAFETY: deliberately unmapped (and aligned, so debug checks do not fire first); the guard is what is tested.
            unsafe { std::ptr::read_volatile(0xdead_beef0 as *const u64) }
        }
        // SAFETY: deliberately faults; the guard catches it.
        let caught = unsafe { guarded(fault as *const () as usize, 0, 0) };
        assert!(matches!(caught, Err(Fault(_))));
    }
}
