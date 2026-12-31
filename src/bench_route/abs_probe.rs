//! ABS probe: locates and samples the game's per-wheel ABS modulator for the HUD's ABS badge.
//!
//! Build 1.0.2.1, from the wheel update at 0x5192470:
//! - the physics wheel object (wheel info +0x1188) has an ABS state machine at +0x60 (int, 0 = off,
//!   1..4 = active phases), a limit value at +0x68 (FLT_MAX while off), +0x64 (reset to 0.0) and a
//!   +0x6c accumulator;
//! - the state machine is the function at 0x2c57a0, called from the wheel update only while the
//!   wheel's +0x1198 flag bit 0x100000 is set and byte +0x1193 bit 0x20 is clear.
//!
//! The probe hooks 0x2c57a0 (to see every modulator call and its result) and samples the wheel
//! objects from the script tick (20 Hz) so the per-wheel state, limit and physical wheel readings
//! can be compared against what the game actually does under braking. The hook is installed at
//! start-up once its bytes are checked; when they do not match it is skipped and the badge simply
//! stays unlit. Sampling is switched on only while the speedometer is on (the badge is the only
//! reader): the hook is always there, so turning the HUD on mid-session lights the badge right
//! away, and while the HUD is off the hook only forwards the call. The formatted readout and log
//! lines are built only under the debug build or when a log subscriber is listening.

#[cfg(feature = "debug")]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// The per-wheel ABS state machine in the wheel update (1.0.2.1).
const ABS_UPDATE: usize = 0x2c_57a0;
/// Its head: `sub rsp, 0x28; vmovaps [rsp+0x10], xmm7` (10 bytes).
const ABS_HEAD: [u8; 10] = [0x48, 0x83, 0xec, 0x28, 0xc5, 0xf8, 0x29, 0x7c, 0x24, 0x10];

// Wheel info object (the wheel component's array at +0x98, the one wheels.rs and smoke.rs read).
const W_BONE: u64 = 0x11a0;
const W_RADIUS: u64 = 0x1290;
const W_FLAGS: u64 = 0x1198;
const W_FLAG1193: u64 = 0x1193;
const W_PHYS: u64 = 0x1188;

// Physics wheel object (wheel info +0x1188): angular speed and the ABS state fields.
const P_WEIGHT: u64 = 0x8;
const P_DRIVE: u64 = 0x0c;
const P_BRAKE: u64 = 0x10;
const P_OMEGA: u64 = 0x14;
const P_ABS_STATE: u64 = 0x60;
const P_ABS_64: u64 = 0x64;
const P_ABS_68: u64 = 0x68;
const P_ABS_6C: u64 = 0x6c;

const MAX_WHEELS: usize = 8;

struct Slot {
    ptr: AtomicU64,
    state: AtomicI32,
    v64: AtomicU32,
    v68: AtomicU32,
    v6c: AtomicU32,
    demand: AtomicU32,
    arg_b: AtomicU32,
    arg_c: AtomicU32,
    arg_d: AtomicU32,
    omega: AtomicU32,
    drive: AtomicU32,
    brake: AtomicU32,
    weight: AtomicU32,
    calls: AtomicU64,
    active_calls: AtomicU64,
    last_state: AtomicI32,
    logged_states: AtomicU32,
    last_release_log: AtomicI64,
    bone: AtomicI32,
    radius: AtomicU32,
    flags: AtomicU64,
    flag1193: AtomicU32,
}

impl Slot {
    const fn new() -> Self {
        Self {
            ptr: AtomicU64::new(0),
            state: AtomicI32::new(0),
            v64: AtomicU32::new(0),
            v68: AtomicU32::new(0),
            v6c: AtomicU32::new(0),
            demand: AtomicU32::new(0),
            arg_b: AtomicU32::new(0),
            arg_c: AtomicU32::new(0),
            arg_d: AtomicU32::new(0),
            omega: AtomicU32::new(0),
            drive: AtomicU32::new(0),
            brake: AtomicU32::new(0),
            weight: AtomicU32::new(0),
            calls: AtomicU64::new(0),
            active_calls: AtomicU64::new(0),
            last_state: AtomicI32::new(0),
            logged_states: AtomicU32::new(0),
            last_release_log: AtomicI64::new(i64::MIN),
            bone: AtomicI32::new(-1),
            radius: AtomicU32::new(0),
            flags: AtomicU64::new(0),
            flag1193: AtomicU32::new(0),
        }
    }

    fn reset(&self) {
        self.ptr.store(0, Ordering::Relaxed);
        self.state.store(0, Ordering::Relaxed);
        self.v64.store(0, Ordering::Relaxed);
        self.v68.store(0, Ordering::Relaxed);
        self.v6c.store(0, Ordering::Relaxed);
        self.demand.store(0, Ordering::Relaxed);
        self.arg_b.store(0, Ordering::Relaxed);
        self.arg_c.store(0, Ordering::Relaxed);
        self.arg_d.store(0, Ordering::Relaxed);
        self.omega.store(0, Ordering::Relaxed);
        self.drive.store(0, Ordering::Relaxed);
        self.brake.store(0, Ordering::Relaxed);
        self.weight.store(0, Ordering::Relaxed);
        self.calls.store(0, Ordering::Relaxed);
        self.active_calls.store(0, Ordering::Relaxed);
        self.last_state.store(0, Ordering::Relaxed);
        self.logged_states.store(0, Ordering::Relaxed);
        self.last_release_log.store(i64::MIN, Ordering::Relaxed);
        self.bone.store(-1, Ordering::Relaxed);
        self.radius.store(0, Ordering::Relaxed);
        self.flags.store(0, Ordering::Relaxed);
        self.flag1193.store(0, Ordering::Relaxed);
    }
}

static SLOTS: [Slot; MAX_WHEELS] = [const { Slot::new() }; MAX_WHEELS];
static HOOKED: AtomicBool = AtomicBool::new(false);
static TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static HOOK_CALLS: AtomicU64 = AtomicU64::new(0);
static HOOK_ACTIVE_CALLS: AtomicU64 = AtomicU64::new(0);
static LAST_ACTIVE: AtomicBool = AtomicBool::new(false);
static LAST_SUMMARY_MS: AtomicI64 = AtomicI64::new(i64::MIN);
static LAST_CAR_PTR: AtomicU64 = AtomicU64::new(0);
static DOT_BITS: AtomicU32 = AtomicU32::new(0);
static PROBE_VISIBLE: AtomicBool = AtomicBool::new(false);
/// Whether the probe samples at all: on while the speedometer is on, off while it is off (the hook
/// stays installed either way).
static SAMPLING: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "debug")]
static HUD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The single indicator dot: lit while the native ABS is actually limiting brake force.
#[allow(dead_code)]
pub const DOT_LABELS: [&str; 1] = ["ABS"];

fn rd<T: Copy>(at: u64) -> Option<T> {
    super::read(at)
}

fn fmt_f(v: f32) -> String {
    if !v.is_finite() {
        return "nan".to_owned();
    }
    if v.abs() > 1.0e6 {
        return "inf".to_owned();
    }
    format!("{v:.4}")
}

fn wheel_label(bone: i32, index: usize) -> String {
    match bone {
        0x1e => "FL".to_owned(),
        0x1f => "FR".to_owned(),
        0x20 => "RL".to_owned(),
        0x21 => "RR".to_owned(),
        _ => format!("W{index}"),
    }
}

fn slot_by_ptr(ptr: u64) -> Option<&'static Slot> {
    if ptr == 0 {
        return None;
    }
    SLOTS.iter().find(|s| s.ptr.load(Ordering::Relaxed) == ptr)
}

fn slot_for(ptr: u64) -> Option<&'static Slot> {
    if ptr == 0 {
        return None;
    }
    if let Some(s) = slot_by_ptr(ptr) {
        return Some(s);
    }
    for s in SLOTS.iter() {
        if s.ptr.load(Ordering::Relaxed) == 0
            && s.ptr.compare_exchange(0, ptr, Ordering::AcqRel, Ordering::Relaxed).is_ok()
        {
            return Some(s);
        }
    }
    None
}

/// One update of the ABS state machine: run the original, then record the wheel's state.
///
/// The function is `(Wheel*, float xmm1, float xmm2, float xmm3, float stack4, float stack5)`;
/// forwarding the same six arguments keeps the original stack layout.
unsafe extern "system" fn abs_hook(wheel: u64, a: f32, b: f32, c: f32, d: f32, e: f32) {
    let tramp = TRAMPOLINE.load(Ordering::Acquire);
    if tramp == 0 {
        return;
    }
    // SAFETY: the trampoline holds the displaced head of the game's function and jumps back into it.
    let orig = unsafe {
        std::mem::transmute::<usize, extern "system" fn(u64, f32, f32, f32, f32, f32)>(tramp)
    };
    orig(wheel, a, b, c, d, e);

    // The HUD is off: forward the call and nothing else.
    if !SAMPLING.load(Ordering::Relaxed) {
        return;
    }
    HOOK_CALLS.fetch_add(1, Ordering::Relaxed);
    let Some(slot) = slot_for(wheel) else { return };
    let state = rd::<i32>(wheel + P_ABS_STATE)
        .filter(|s| (0..=4).contains(s))
        .unwrap_or(0);
    let v64 = rd::<f32>(wheel + P_ABS_64).unwrap_or(f32::NAN);
    let v68 = rd::<f32>(wheel + P_ABS_68).unwrap_or(f32::NAN);
    let v6c = rd::<f32>(wheel + P_ABS_6C).unwrap_or(f32::NAN);
    let omega = rd::<f32>(wheel + P_OMEGA).unwrap_or(f32::NAN);
    let drive = rd::<f32>(wheel + P_DRIVE).unwrap_or(f32::NAN);
    let brake = rd::<f32>(wheel + P_BRAKE).unwrap_or(f32::NAN);
    let weight = rd::<f32>(wheel + P_WEIGHT).unwrap_or(f32::NAN);

    slot.state.store(state, Ordering::Relaxed);
    slot.v64.store(v64.to_bits(), Ordering::Relaxed);
    slot.v68.store(v68.to_bits(), Ordering::Relaxed);
    slot.v6c.store(v6c.to_bits(), Ordering::Relaxed);
    slot.demand.store(a.to_bits(), Ordering::Relaxed);
    slot.arg_b.store(b.to_bits(), Ordering::Relaxed);
    slot.arg_c.store(c.to_bits(), Ordering::Relaxed);
    slot.arg_d.store(d.to_bits(), Ordering::Relaxed);
    slot.omega.store(omega.to_bits(), Ordering::Relaxed);
    slot.drive.store(drive.to_bits(), Ordering::Relaxed);
    slot.brake.store(brake.to_bits(), Ordering::Relaxed);
    slot.weight.store(weight.to_bits(), Ordering::Relaxed);

    let calls = slot.calls.fetch_add(1, Ordering::Relaxed) + 1;
    let clamp = (1..=3).contains(&state)
        && d.is_finite()
        && d > 0.0
        && v68.is_finite()
        && v68 < d * 0.98;
    if clamp {
        slot.active_calls.fetch_add(1, Ordering::Relaxed);
        HOOK_ACTIVE_CALLS.fetch_add(1, Ordering::Relaxed);
    }
    let prev = slot.last_state.swap(state, Ordering::Relaxed);
    let mut log = calls == 1;
    if (1..=4).contains(&state) {
        let bit = 1u32 << (state - 1);
        if slot.logged_states.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
            log = true;
        }
    } else if state == 0 && prev != 0 {
        let now = super::since_epoch_ms();
        let last = slot.last_release_log.load(Ordering::Relaxed);
        if now.saturating_sub(last) >= 200 {
            slot.last_release_log.store(now, Ordering::Relaxed);
            log = true;
        }
    }
    if log {
        tracing::info!(
            wheel = %format!("{wheel:#x}"),
            state,
            prev,
            calls,
            a = %fmt_f(a),
            b = %fmt_f(b),
            c = %fmt_f(c),
            d = %fmt_f(d),
            v64 = %fmt_f(v64),
            v68 = %fmt_f(v68),
            v6c = %fmt_f(v6c),
            omega = %fmt_f(omega),
            drive = %fmt_f(drive),
            brake = %fmt_f(brake),
            weight = %fmt_f(weight),
            "horizon abs: hook"
        );
    }
}

/// A 64 KB page of ours inside a ±2 GB reach of `near`, or null (the same approach as the gearbox hook).
fn page_near(near: usize) -> *mut u8 {
    for i in 1..0x2000u64 {
        for dir in [1i64, -1] {
            let cand = (near as i64 + dir * i as i64 * 0x1_0000) as usize;
            if cand < 0x1_0000 {
                continue;
            }
            // SAFETY: an address hint only: the allocation is refused if the range is taken.
            let p = unsafe {
                VirtualAlloc(cand as *const _, 0x1_0000, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE)
            };
            if !p.is_null() {
                return p.cast();
            }
        }
    }
    std::ptr::null_mut()
}

/// Hooks the per-wheel ABS state machine when the image is build 1.0.2.1 and its head is unchanged.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs yet.
pub(super) unsafe fn install_hook(base: usize, size: usize) {
    if HOOKED.load(Ordering::Relaxed) {
        return;
    }
    if ABS_UPDATE + ABS_HEAD.len() > size {
        tracing::warn!("horizon abs: the ABS update is outside the image; not hooked");
        return;
    }
    let at = base + ABS_UPDATE;
    // SAFETY: inside the mapped image (checked above).
    let head = unsafe { std::slice::from_raw_parts(at as *const u8, ABS_HEAD.len()) };
    if head != ABS_HEAD {
        tracing::warn!(
            head = %head.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "),
            "horizon abs: the ABS update is not as 1.0.2.1 has it; not hooked"
        );
        return;
    }
    // SAFETY: a fresh page of our own for the trampoline.
    let trampoline = unsafe {
        VirtualAlloc(std::ptr::null(), 64, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE)
    }
    .cast::<u8>();
    if trampoline.is_null() {
        tracing::warn!("horizon abs: no memory for the ABS hook");
        return;
    }
    // SAFETY: our page: the displaced head, then a jump back to just after it.
    unsafe {
        std::ptr::copy_nonoverlapping(head.as_ptr(), trampoline, ABS_HEAD.len());
        let mut back = [0xffu8, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        back[6..].copy_from_slice(&((at + ABS_HEAD.len()) as u64).to_le_bytes());
        std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline.add(ABS_HEAD.len()), back.len());
    }
    TRAMPOLINE.store(trampoline as usize, Ordering::Release);
    // A stub near the image that jumps to us by absolute address.
    let stub = page_near(at);
    if stub.is_null() {
        tracing::warn!("horizon abs: no page near the image for the ABS hook; not hooked");
        return;
    }
    // SAFETY: our page (allocated above): `jmp qword ptr [rip+0]` then the address.
    unsafe {
        let mut jump = [0xffu8, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        jump[6..].copy_from_slice(
            &(abs_hook as unsafe extern "system" fn(u64, f32, f32, f32, f32, f32) as usize as u64)
                .to_le_bytes(),
        );
        std::ptr::copy_nonoverlapping(jump.as_ptr(), stub, jump.len());
    }
    let mut patch = [0x90u8; ABS_HEAD.len()];
    patch[0] = 0xe9;
    let rel = stub as i64 - (at + 5) as i64;
    let Ok(rel) = i32::try_from(rel) else {
        tracing::warn!("horizon abs: the ABS stub is out of reach; not hooked");
        return;
    };
    patch[1..5].copy_from_slice(&rel.to_le_bytes());
    let mut old = 0;
    // SAFETY: the update's head (checked above), made writable for the write and put back.
    unsafe {
        if VirtualProtect(at as *const _, patch.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            tracing::warn!("horizon abs: the ABS update would not become writable; not hooked");
            return;
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, patch.len());
        VirtualProtect(at as *const _, patch.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, patch.len());
    }
    HOOKED.store(true, Ordering::Relaxed);
    tracing::info!(rva = %format!("{ABS_UPDATE:#x}"), "horizon abs: probe hook installed");
}

#[cfg(feature = "debug")]
fn set_hud(lines: Vec<String>) {
    *HUD.lock().unwrap_or_else(|e| e.into_inner()) = lines;
}

/// The probe's HUD lines for the top-right debug readout.
#[cfg(feature = "debug")]
pub fn hud_lines() -> Vec<String> {
    HUD.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Whether any sampled wheel is currently being clamped by the ABS.
pub fn active() -> bool {
    SLOTS.iter().any(|s| {
        let state = s.state.load(Ordering::Relaxed);
        let pre = f32::from_bits(s.arg_d.load(Ordering::Relaxed));
        let v68 = f32::from_bits(s.v68.load(Ordering::Relaxed));
        (1..=3).contains(&state) && pre.is_finite() && pre > 0.0 && v68.is_finite() && v68 < pre * 0.98
    })
}

/// The indicator dot: (visible in a car, lit while ABS is actually clamping the brake force).
#[allow(dead_code)]
pub fn dots() -> (bool, u32) {
    (PROBE_VISIBLE.load(Ordering::Relaxed), DOT_BITS.load(Ordering::Relaxed))
}

/// One script-tick sample (20 Hz): reads the wheel objects and the ABS state, updates the HUD and logs.
pub(super) fn tick(ptr: Option<u64>) {
    // Sampling runs only while the speedometer is on and the player is in a car; the hook stays
    // installed, so turning the HUD on mid-session starts the badge right away, and turning it off
    // (or leaving the car) drops the sampling work to one atomic load per call.
    let wanted = crate::speedo::style() != crate::speedo::Style::Off;
    let sampling = wanted && ptr.is_some() && HOOKED.load(Ordering::Relaxed);
    SAMPLING.store(sampling, Ordering::Relaxed);
    let Some(ptr) = ptr.filter(|_| sampling) else {
        for s in SLOTS.iter() {
            if s.ptr.load(Ordering::Relaxed) != 0 {
                s.reset();
            }
        }
        #[cfg(feature = "debug")]
        set_hud(Vec::new());
        LAST_ACTIVE.store(false, Ordering::Relaxed);
        LAST_CAR_PTR.store(0, Ordering::Relaxed);
        DOT_BITS.store(0, Ordering::Relaxed);
        PROBE_VISIBLE.store(false, Ordering::Relaxed);
        return;
    };

    // The readout strings and log lines are built only for the debug build's readout or a log
    // subscriber; a plain release build does the two readings the badge needs (`state`, `v68`).
    let log = tracing::enabled!(tracing::Level::INFO);
    let readout = cfg!(feature = "debug") || log;
    let id = rd::<u32>(ptr + 0x9c);
    let wc = id.and_then(super::handling::wheel_comp);
    let mut current = [0u64; MAX_WHEELS];
    let mut cur_n = 0usize;
    let mut any_wheel = false;
    #[cfg(feature = "debug")]
    let mut active_parts: Vec<String> = Vec::new();
    let mut details: Vec<String> = Vec::new();
    let mut active_any = false;

    if let (Some(wc), Some(_)) = (wc, id) {
        let n = rd::<i32>(wc + 0x94).unwrap_or(0).clamp(0, MAX_WHEELS as i32);
        let arr = rd::<u64>(wc + 0x98).unwrap_or(0);
        if arr > 0x10000 {
            for i in 0..n as u64 {
                let Some(info) = rd::<u64>(arr + i * 8).filter(|&w| w > 0x10000) else { continue };
                let p = rd::<u64>(info + W_PHYS).filter(|&p| p > 0x10000).unwrap_or(0);
                if p == 0 {
                    if readout {
                        let bone = rd::<i16>(info + W_BONE).unwrap_or(-1) as i32;
                        let flags = rd::<u64>(info + W_FLAGS).unwrap_or(0);
                        let flag1193 = rd::<u32>(info + W_FLAG1193).unwrap_or(0) & 0xff;
                        let label = wheel_label(bone, i as usize);
                        details.push(format!(
                            "{label}@info={info:#x}:p=none fl={flags:#x} f1193={flag1193:#x}"
                        ));
                    }
                    continue;
                }
                any_wheel = true;
                current[cur_n] = p;
                cur_n += 1;
                let Some(slot) = slot_for(p) else { continue };
                let state = rd::<i32>(p + P_ABS_STATE)
                    .filter(|s| (0..=4).contains(s))
                    .unwrap_or(0);
                let v68 = rd::<f32>(p + P_ABS_68).unwrap_or(f32::NAN);
                slot.state.store(state, Ordering::Relaxed);
                slot.v68.store(v68.to_bits(), Ordering::Relaxed);
                slot.last_state.store(state, Ordering::Relaxed);
                // d is the pre-limit brake force 0x5192cc0 receives; 0x68 is the limit the state
                // machine writes. States 1..3 clamp min(pre-limit, limit), so only 0x68 < d means
                // the brake force is really being cut. State 3 otherwise holds 0x68 = d (no cut)
                // and lingers while residual brake/engine-braking demand keeps the machine alive.
                let pre = if state == 0 {
                    0.0
                } else {
                    f32::from_bits(slot.arg_d.load(Ordering::Relaxed))
                };
                let clamp = (1..=3).contains(&state)
                    && pre.is_finite()
                    && pre > 0.0
                    && v68.is_finite()
                    && v68 < pre * 0.98;
                if clamp {
                    active_any = true;
                    #[cfg(feature = "debug")]
                    {
                        let bone = rd::<i16>(info + W_BONE).unwrap_or(-1) as i32;
                        active_parts.push(format!("{}={state}", wheel_label(bone, i as usize)));
                    }
                }
                if readout {
                    let bone = rd::<i16>(info + W_BONE).unwrap_or(-1) as i32;
                    let radius = rd::<f32>(info + W_RADIUS).unwrap_or(0.0);
                    let flags = rd::<u64>(info + W_FLAGS).unwrap_or(0);
                    let flag1193 = rd::<u32>(info + W_FLAG1193).unwrap_or(0) & 0xff;
                    let v64 = rd::<f32>(p + P_ABS_64).unwrap_or(f32::NAN);
                    let v6c = rd::<f32>(p + P_ABS_6C).unwrap_or(f32::NAN);
                    let omega = rd::<f32>(p + P_OMEGA).unwrap_or(f32::NAN);
                    let drive = rd::<f32>(p + P_DRIVE).unwrap_or(f32::NAN);
                    let brake = rd::<f32>(p + P_BRAKE).unwrap_or(f32::NAN);
                    slot.bone.store(bone, Ordering::Relaxed);
                    slot.radius.store(radius.to_bits(), Ordering::Relaxed);
                    slot.flags.store(flags, Ordering::Relaxed);
                    slot.flag1193.store(flag1193, Ordering::Relaxed);
                    slot.v64.store(v64.to_bits(), Ordering::Relaxed);
                    slot.v6c.store(v6c.to_bits(), Ordering::Relaxed);
                    slot.omega.store(omega.to_bits(), Ordering::Relaxed);
                    slot.drive.store(drive.to_bits(), Ordering::Relaxed);
                    slot.brake.store(brake.to_bits(), Ordering::Relaxed);
                    let label = wheel_label(bone, i as usize);
                    let demand = if state == 0 {
                        0.0
                    } else {
                        f32::from_bits(slot.demand.load(Ordering::Relaxed))
                    };
                    let lin = omega * radius;
                    details.push(format!(
                        "{label}@{p:#x}:st={state} dm={} pre={} clp={clamp} v64={} v68={} v6c={} om={} lin={} drv={} brk={} fl={flags:#x} f1193={flag1193:#x}",
                        fmt_f(demand),
                        fmt_f(pre),
                        fmt_f(v64),
                        fmt_f(v68),
                        fmt_f(v6c),
                        fmt_f(omega),
                        fmt_f(lin),
                        fmt_f(drive),
                        fmt_f(brake),
                    ));
                }
            }
        }
    }
    if readout && details.is_empty() {
        details.push(format!("no wheels: wc={wc:?} id={id:?}"));
    }

    for s in SLOTS.iter() {
        let p = s.ptr.load(Ordering::Relaxed);
        if p != 0 && !current[..cur_n].contains(&p) {
            s.reset();
        }
    }

    DOT_BITS.store(u32::from(active_any), Ordering::Relaxed);
    PROBE_VISIBLE.store(true, Ordering::Relaxed);

    #[cfg(feature = "debug")]
    {
        let hud = if active_any {
            vec![format!("ABS: {}", active_parts.join(" "))]
        } else {
            let calls = HOOK_CALLS.load(Ordering::Relaxed);
            let active_calls = HOOK_ACTIVE_CALLS.load(Ordering::Relaxed);
            vec![format!("ABS: off (hook {calls}, act {active_calls})")]
        };
        set_hud(hud);
    }

    let was = LAST_ACTIVE.swap(active_any, Ordering::Relaxed);
    if !readout {
        LAST_CAR_PTR.store(ptr, Ordering::Relaxed);
        return;
    }
    let now = super::since_epoch_ms();
    let speed = super::vehicle_speed().unwrap_or(0.0);
    let calls = HOOK_CALLS.load(Ordering::Relaxed);
    let active_calls = HOOK_ACTIVE_CALLS.load(Ordering::Relaxed);
    if active_any != was
        || (active_any && now.saturating_sub(LAST_SUMMARY_MS.load(Ordering::Relaxed)) >= 250)
    {
        LAST_SUMMARY_MS.store(now, Ordering::Relaxed);
        tracing::info!(
            speed_mps = speed,
            active = active_any,
            calls,
            active_calls,
            wheels = %details.join(" | "),
            "horizon abs: probe"
        );
    }
    if any_wheel && LAST_CAR_PTR.swap(ptr, Ordering::Relaxed) != ptr {
        tracing::info!(
            speed_mps = speed,
            wheels = %details.join(" | "),
            "horizon abs: car"
        );
    }
}
