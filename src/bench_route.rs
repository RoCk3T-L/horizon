//! The game-side work of the tuning menu: the player's car's tune (engine power, top speed), and the
//! submodules' own (`handling`, `wheels`, `stance`, `smoke`, `carvol`, `enginesnd`, `drift`), run from the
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

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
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

pub mod drift;
mod drift_routes;
pub mod handling;
mod ghost;
pub mod stance;
pub mod wheels;
pub mod carvol;
pub mod smoke;
pub mod enginesnd;
mod engine_sounds;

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
    GET_FRAME_COUNT = "GET_FRAME_COUNT", 0x030E_FF3E_8820_56A7, 0x3E8_5700;
    GET_ENTITY_COORDS = "GET_ENTITY_COORDS", 0x6C66_0BB2_5792_A0F9, 0x3C0_9D00;
    SET_ENTITY_COORDS_NO_OFFSET = "SET_ENTITY_COORDS_NO_OFFSET", 0x53E2_5C7A_DC65_CCAE, 0x3C1_36D0;
    SET_ENTITY_HEADING = "SET_ENTITY_HEADING", 0xBA3B_9AE4_30D4_63F9, 0x3C1_3B80;
    FREEZE_ENTITY_POSITION = "FREEZE_ENTITY_POSITION", 0x294E_68AB_8261_0485, 0x3C0_8A00;
    GET_ENTITY_MODEL = "GET_ENTITY_MODEL", 0x6DEF_2C9A_2589_560C, 0x3C0_A460;
    GET_ENTITY_SPEED = "GET_ENTITY_SPEED", 0x5ACC_207E_0494_5AEF, 0x3C0_A900;
    GET_GROUND_Z = "GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD", 0x9CE6_1954_D5D6_3565, 0x3E8_5910;
    // The tune's (larp_hle::vehmenu): handler places checked against the ids in the image.
    GET_VEHICLE_PED_IS_USING = "GET_VEHICLE_PED_IS_USING", 0xE5D1_5782_9F6B_52FE, 0x4BF_5050;
    IS_PED_SITTING_IN_ANY_VEHICLE = "IS_PED_SITTING_IN_ANY_VEHICLE", 0x1246_0107_7D95_5A79, 0x4BF_6260;
    IS_PED_ON_FOOT = "IS_PED_ON_FOOT", 0x4C80_A64D_FE01_1982, 0x4BD_1280;
    GET_PED_IN_VEHICLE_SEAT = "GET_PED_IN_VEHICLE_SEAT", 0x8F49_AC99_44BF_22DD, 0x4A8_5110;
    SET_VEHICLE_CHEAT_POWER_INCREASE = "SET_VEHICLE_CHEAT_POWER_INCREASE", 0xAD41_E5E7_3182_066B, 0x4A9_2630;
    MODIFY_VEHICLE_TOP_SPEED = "MODIFY_VEHICLE_TOP_SPEED", 0x8B35_3295_CA52_6C73, 0x4A8_BE20;
    GET_VEHICLE_ESTIMATED_MAX_SPEED = "GET_VEHICLE_ESTIMATED_MAX_SPEED", 0x6EAD_60F4_01AD_0CBB, 0x4A8_66B0;
    // Drift missions (`drift`): checked with natscan against the image like the rest.
    GET_ENTITY_SPEED_VECTOR = "GET_ENTITY_SPEED_VECTOR", 0x95BE_623A_0D24_F67E, 0x3C0_A880;
    SET_ENTITY_ALPHA = "SET_ENTITY_ALPHA", 0xE261_8458_F208_96D4, 0x3C1_2E30;
    RESET_ENTITY_ALPHA = "RESET_ENTITY_ALPHA", 0xB886_2654_8BB4_610B, 0x3C1_1D20;
    SET_ENTITY_NO_COLLISION_ENTITY = "SET_ENTITY_NO_COLLISION_ENTITY", 0x7DDC_3C72_1FC8_40F9, 0x3C1_4850;
    BLIP_ADD_FOR_COORDS = "BLIP_ADD_FOR_COORDS", 0x0969_2FFD_AAB2_62AC, 0x44B_BFE0;
    DOES_BLIP_EXIST = "DOES_BLIP_EXIST", 0xBF7F_4C4E_327D_05E8, 0x44B_DB20;
    SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME = "SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0x03D8_4ECC_9F9C_8B14, 0x4A9_2990;
    SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME = "SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0x6F1E_15F3_E06E_2BBB, 0x4A9_0FD0;
    SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME = "SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME", 0xC729_E2B5_0120_5689, 0x4A9_08C0;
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
}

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
struct Entity([u64; 2]);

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

fn cells_of(parts: &[&[u64]]) -> Vec<u64> {
    parts.concat()
}

fn player() -> Step<Entity> {
    let r = call(PLAYER_PED_ID, &[])?;
    Ok(Entity([r[0], r[1]]))
}

fn coords(e: Entity) -> Step<(f32, f32, f32)> {
    let r = call(GET_ENTITY_COORDS, &[e.0[0], e.0[1], 0])?;
    Ok((
        f32::from_bits(r[0] as u32),
        f32::from_bits((r[0] >> 32) as u32),
        f32::from_bits(r[1] as u32),
    ))
}

/// The ground's height under (x, y), once it has streamed in.
fn ground_z(x: f32, y: f32) -> Step<Option<f32>> {
    let mut z = 0f32;
    let mut normal = [0f32; 4];
    let v = vector(x, y, 1000.0);
    // The native writes through plain pointers (float*, vector*).
    let r = call(
        GET_GROUND_Z,
        &[
            v[0],
            v[1],
            &mut z as *mut f32 as u64,
            normal.as_mut_ptr() as u64,
        ],
    )?;
    Ok((r[0] & 0xff != 0).then_some(z))
}

fn freeze(e: Entity, on: bool) -> Step<()> {
    call(FREEZE_ENTITY_POSITION, &[e.0[0], e.0[1], flag(on)]).map(drop)
}

fn teleport(e: Entity, x: f32, y: f32, z: f32) -> Step<()> {
    let v = vector(x, y, z);
    // The no-offset form is the one the drift missions move with; `SET_ENTITY_COORDS`
    // left the vehicle where it was.
    call(
        SET_ENTITY_COORDS_NO_OFFSET,
        &cells_of(&[&e.0, &v, &[0, 0, 0, f(0.0)]]),
    )
    .map(drop)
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

fn readable(at: u64, len: usize) -> bool {
    if at < 0x10000 || at.checked_add(len as u64).is_none() {
        return false;
    }
    let mut page = at & !0xfff;
    while page < at + len as u64 {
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
        if got == 0
            || info.State != MEM_COMMIT
            || info.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0
            || info.Protect & 0xee == 0
        {
            return false;
        }
        page += 0x1000;
    }
    true
}

/// A value of the game's memory, if readable.
fn read<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: committed and readable (checked just before).
    readable(at, size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

fn read_bytes(at: u64, out: &mut [u8]) -> bool {
    if !readable(at, out.len()) {
        return false;
    }
    // SAFETY: committed and readable (checked just before).
    unsafe { std::ptr::copy_nonoverlapping(at as *const u8, out.as_mut_ptr(), out.len()) };
    true
}

// ---------------------------------------------------------------------------
// The tick
// ---------------------------------------------------------------------------

fn int_result(n: Native) -> Step<i64> {
    Ok(i64::from(call(n, &[])?[0] as u32 as i32))
}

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

/// Hooks PLAYER_PED_ID's handler when the menu is on (`LARP_VEH_MENU=0`: off).
/// On another game build, or with a handler not as expected, the menu's work
/// is left off (the title then runs without a tune).
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs
/// yet.
pub unsafe fn apply_asked(base: usize, size: usize) {
    // The F11 vehicle menu (larp_hle::vehmenu) runs from the same hook; LARP_VEH_MENU=0 leaves it off.
    let menu = std::env::var("LARP_VEH_MENU").map_or(true, |v| v.trim() != "0");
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
        "vehicle menu: natives checked, the tune runs from the game's script tick (F11)"
    );
    // SAFETY: the image checked above (build 1.0.2.1, natives where it has them).
    unsafe { handling::install_gearbox_hook(base, size) };
}

// ---------------------------------------------------------------------------
// The vehicle menu's tune (larp_hle::vehmenu, F11)
// ---------------------------------------------------------------------------

/// The F11 menu's tune for the player's vehicle: an engine power multiplier and metres a second of top speed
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
/// The player's vehicle's model key (`GET_ENTITY_MODEL`), read with its top speed.
static MODEL: AtomicU64 = AtomicU64::new(0);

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
    BASE_TOP.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?;
    Some(MODEL.load(Ordering::Relaxed)).filter(|&m| m != 0)
}

/// The player's vehicle's own top speed (m/s, as the game estimates it before any tune), while it sits in one.
pub fn vehicle_top_speed() -> Option<f32> {
    if vehicle_speed().is_none() {
        return None;
    }
    BASE_TOP.lock().unwrap_or_else(|e| e.into_inner()).map(|b| b.1)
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
                    MODEL.store(model, Ordering::Relaxed);
                }
                _ => {
                    *base = None;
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
    let power = (before.power != tune.power).then(|| call(SET_VEHICLE_CHEAT_POWER_INCREASE, &[a, b, f(tune.power)]).is_ok());
    let top = (before.top_speed_add != tune.top_speed_add).then(|| call(MODIFY_VEHICLE_TOP_SPEED, &[a, b, f(percent)]).is_ok());
    tracing::info!(power = tune.power, top_speed_add_mps = tune.top_speed_add, percent, power_set = ?power, top_set = ?top, "vehicle menu: tune applied");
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

fn since_epoch_ms() -> i64 {
    SPEED_EPOCH.get_or_init(Instant::now).elapsed().as_millis() as i64
}

/// The player's vehicle's speed, m/s, read in the last half second (none on foot).
pub fn vehicle_speed() -> Option<f32> {
    // (Never read: SPEED_AT is i64::MIN, and the difference saturates far past the half second.)
    // 1.5 s: a slow stretch of script ticks made it lapse at half a second, and the gauge blinked off.
    (since_epoch_ms().saturating_sub(SPEED_AT.load(Ordering::Relaxed)) < 1500)
        .then(|| f32::from_bits(SPEED.load(Ordering::Relaxed) as u32))
}

/// What the menu's own per-tick work costs while a car is driven: a drive's hitches would show here.
static DRIVE_TICKS: AtomicU64 = AtomicU64::new(0);
static DRIVE_CARS: AtomicU64 = AtomicU64::new(0);
static DRIVE_US: AtomicU64 = AtomicU64::new(0);
static DRIVE_WORST: AtomicU64 = AtomicU64::new(0);
/// The worst each step of a driving tick took, so a hitch can be put on one of them.
static STEP_WORST: [AtomicU64; 6] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
const STEP_NAMES: [&str; 6] = ["tune", "handling", "stance", "wheels", "carvol", "fx"];
/// The two other steps of the script tick, outside the car's branch.
static PULSE_WORST: AtomicU64 = AtomicU64::new(0);
static DRIFT_WORST: AtomicU64 = AtomicU64::new(0);

fn note_steps(us: [u64; 6]) {
    for (at, took) in us.iter().enumerate() {
        STEP_WORST[at].fetch_max(*took, Ordering::Relaxed);
    }
}

fn idle() {
    let at = Instant::now();
    idle_look();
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
                    "drive steps (worst ms): {}, pulse {:.2}, drift {:.2}",
                    steps.join(", "),
                    PULSE_WORST.swap(0, Ordering::Relaxed) as f64 / 1000.0,
                    DRIFT_WORST.swap(0, Ordering::Relaxed) as f64 / 1000.0
                );
            }
        });
    });
}

/// When the idle look last ran (fifty times a second at most).
static LOOK_AT: Mutex<Option<Instant>> = Mutex::new(None);

/// The idle look, twenty times a second: the tune onto the player's car, and each submodule's own step.
fn idle_look() {
    let now = Instant::now();
    {
        let mut last = LOOK_AT.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(50)) {
            return;
        }
        *last = Some(now);
    }
    let Ok(Some(v)) = my_vehicle() else {
        carvol::tick(None);
        smoke::tick(None, None);
        return;
    };
    if let Ok(r) = call(GET_ENTITY_SPEED, &[v.0[0], v.0[1]]) {
        DRIVE_CARS.fetch_add(1, Ordering::Relaxed);
        SPEED.store(i64::from(r[0] as u32), Ordering::Relaxed);
        SPEED_AT.store(since_epoch_ms(), Ordering::Relaxed);
    }
    // Per step, for finding which of them eats a frame when a car is driven.
    let at = Instant::now();
    apply_tune(v);
    let tune = at.elapsed().as_micros() as u64;
    let at = Instant::now();
    handling::tick(v);
    let handling = at.elapsed().as_micros() as u64;
    let at = Instant::now();
    stance::tick(v);
    let stance = at.elapsed().as_micros() as u64;
    let at = Instant::now();
    wheels::tick(v);
    let wheels = at.elapsed().as_micros() as u64;
    let at = Instant::now();
    carvol::tick(Some(v));
    let carvol = at.elapsed().as_micros() as u64;
    let at = Instant::now();
    let ptr = (smoke::level() > 0 || enginesnd::active()).then(|| handling::vehicle_ptr(v)).flatten();
    smoke::tick(Some(v), ptr);
    enginesnd::tick(Some(v), ptr);
    let fx = at.elapsed().as_micros() as u64;
    note_steps([tune, handling, stance, wheels, carvol, fx]);
}

/// The hook is in for the menu.
static VEH_HOOKED: AtomicBool = AtomicBool::new(false);

/// One step of the menu's work, on a game script thread's PLAYER_PED_ID call: the idle look, and the drift
/// missions'.
fn veh_tick() {
    let at = Instant::now();
    carvol::pulse();
    PULSE_WORST.fetch_max(at.elapsed().as_micros() as u64, Ordering::Relaxed);
    idle();
    let at = Instant::now();
    drift::tick();
    DRIFT_WORST.fetch_max(at.elapsed().as_micros() as u64, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;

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
            // SAFETY: deliberately unmapped; the guard is what is tested.
            unsafe { std::ptr::read_volatile(1 as *const u64) }
        }
        // SAFETY: deliberately faults; the guard catches it.
        let caught = unsafe { guarded(fault as *const () as usize, 0, 0) };
        assert!(matches!(caught, Err(Fault(_))));
    }
}
