//! Driving assists: traction control (TCR) and launch control (LC), plus the settings the
//! Settings > Assists group edits. Runs from a fast tick in veh_tick (about 60 Hz) so the
//! control loop is quicker than the 20 Hz idle look.
//!
//! TCR reads the game's own per-wheel slip (the same getter the burnout smoke uses) on the
//! driven wheels and cuts the engine's drive in one place only: the throttle the vehicle's
//! control component takes (the short-lived pedal write LC uses, which outranks the player's own
//! throttle while it lasts). A PID controller on the filtered slip (proportional band 1.2 slip
//! over the limit, derivative damping, an integral capped at TCR_INTEGRAL_MAX for the steady
//! error, hysteresis and a gentler release so the power comes back without re-spinning the
//! tyres) sets `cut` (0..1), the share of drive taken off, written every tick as
//! `throttle x (1 - cut)` while the cut is on. The TC power cut setting caps `cut` and the TC
//! slip limit is the slip it regulates to. The integral is capped so a smaller power cut is not
//! cancelled by it: the slip the controller settles at rises as the setting drops (full authority
//! holds the limit, half settles above it, little barely helps).
//!
//! The per-wheel drive-force clamp (physics wheel +0x0c in the ABS hook) and the cheat power
//! native are not used by TCR: the clamp did not bite on this build and the native carries only
//! the menu's engine power tune (`menu power - 1`, an increase over stock).
//!
//! LC holds the engine on a target share of the redline while the player holds brake/handbrake
//! and throttle at a standstill, by injecting short-lived throttle inputs through the vehicle's
//! control component (0x5299a50, Kerosene/VISE's pedal write). Releasing the brake launches:
//! injection stops and TCR takes over the wheelspin. Player brake/handbrake inputs are never
//! overwritten, so they stay readable through VI_GET_VEHICLE_CONTROL_INPUT.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::{Entity, call, f, read};

/// Assists start off; the Settings > Assists switches turn them on.
const TCR_ENABLED_DEFAULT: bool = false;
pub const TCR_SLIP_DEFAULT: u32 = 15;
pub const TCR_SLIP_MIN: u32 = 5;
/// The slip limit is a share over grip (1.0): up to 100% (slip 2.0) lets the car spin visibly
/// before TCR steps in, 5% (1.05) holds it right at the edge.
pub const TCR_SLIP_MAX: u32 = 100;
const TCR_SLIP_STEP: u32 = 1;
pub const TCR_CUT_DEFAULT: u32 = 100;
pub const TCR_CUT_MIN: u32 = 20;
pub const TCR_CUT_MAX: u32 = 100;
const TCR_CUT_STEP: u32 = 5;
const LC_ENABLED_DEFAULT: bool = false;
/// ABS starts on (the game's own); the Settings > Assists switch turns it off.
const ABS_ENABLED_DEFAULT: bool = true;
pub const LC_RPM_DEFAULT: u32 = 60;
pub const LC_RPM_MIN: u32 = 30;
pub const LC_RPM_MAX: u32 = 90;
const LC_RPM_STEP: u32 = 5;

/// Slip controller: proportional band (slip over the limit that asks a full cut), hysteresis
/// (slip under the limit that releases it), integral time, derivative time (damping: a fast
/// spin-up is cut before the slip has climbed), slip low-pass, and the cut's attack / release
/// time constants.
const TCR_BAND: f32 = 1.2;
const TCR_HYST: f32 = 0.05;
const TCR_INTEGRAL_TIME: f32 = 1.0;
/// The integral may carry at most this share of the controller's output (0..1). The rest is left
/// to the proportional term, so a smaller TC power cut shows up as a higher slip the controller
/// settles at instead of being cancelled by the integral: with full authority the slip holds at
/// the limit, with half authority it settles visibly above it, with little it barely helps.
const TCR_INTEGRAL_MAX: f32 = 0.5;
const TCR_DERIVATIVE_TIME: f32 = 0.05;
const TCR_SLIP_TAU: f32 = 0.02;
const TCR_ATTACK_TAU: f32 = 0.06;
const TCR_RELEASE_TAU: f32 = 0.15;

/// Game control component accessor and short-lived pedal write (build 1.0.2.1, Kerosene/VISE).
const CONTROL_COMPONENT: usize = 0x4ec_2d10;
const PEDAL_WRITE: usize = 0x529_9a50;
const CONTROL_HEAD: [u8; 14] = [0x89, 0xc8, 0x25, 0, 0, 0x3e, 0, 0x3d, 0, 0, 4, 0, 0x75, 0x3a];
const PEDAL_HEAD: [u8; 16] = [
    0x48, 0x83, 0xec, 0x38, 0x8b, 0x44, 0x24, 0x60, 0x4d, 0x8b, 0x10, 0x4c, 0x8d, 0x44, 0x24, 0x30,
];
const PEDAL_GAS: u64 = 0xEA01_51DC_0000_0000;
const KEY_GAS: u32 = 0xEA01_51DC;
const KEY_BRAKE: u32 = 0x0E83_633C;
const KEY_HANDBRAKE: u32 = 0x281E_61A5;

/// The ABS gate bit in a wheel info's flag word (+0x1198). The wheel update only calls the ABS
/// state machine while it is set; the game derives it at wheel set-up as
/// `~(WheelsHandlingData.Flags & 0x100000)` (the handling's "no ABS" bit).
const WHEEL_ABS_BIT: u64 = 0x10_0000;
/// The wheels' flag word offset in a wheel info object.
const WHEEL_FLAGS: u64 = 0x1198;

static TCR_ENABLED: AtomicBool = AtomicBool::new(TCR_ENABLED_DEFAULT);
static TCR_SLIP: AtomicU32 = AtomicU32::new(TCR_SLIP_DEFAULT);
static TCR_CUT: AtomicU32 = AtomicU32::new(TCR_CUT_DEFAULT);
static LC_ENABLED: AtomicBool = AtomicBool::new(LC_ENABLED_DEFAULT);
static ABS_ENABLED: AtomicBool = AtomicBool::new(ABS_ENABLED_DEFAULT);
static LC_RPM: AtomicU32 = AtomicU32::new(LC_RPM_DEFAULT);
static TCR_ACTIVE: AtomicBool = AtomicBool::new(false);
static LC_ACTIVE: AtomicBool = AtomicBool::new(false);
static LC_OK: AtomicBool = AtomicBool::new(false);

/// The player's car as the idle look last saw it: (entity, vehicle object).
static CAR: Mutex<Option<(Entity, u64)>> = Mutex::new(None);

pub fn tcr_enabled() -> bool {
    TCR_ENABLED.load(Ordering::Relaxed)
}

pub fn set_tcr_enabled(on: bool) {
    TCR_ENABLED.store(on, Ordering::Relaxed);
}

pub fn tcr_slip_percent() -> u32 {
    TCR_SLIP.load(Ordering::Relaxed)
}

pub fn set_tcr_slip_percent(v: u32) {
    TCR_SLIP.store(v.clamp(TCR_SLIP_MIN, TCR_SLIP_MAX), Ordering::Relaxed);
}

pub fn step_tcr_slip(up: bool) {
    let v = tcr_slip_percent();
    set_tcr_slip_percent(if up { v.saturating_add(TCR_SLIP_STEP) } else { v.saturating_sub(TCR_SLIP_STEP) });
}

pub fn tcr_cut_percent() -> u32 {
    TCR_CUT.load(Ordering::Relaxed)
}

pub fn set_tcr_cut_percent(v: u32) {
    TCR_CUT.store(v.clamp(TCR_CUT_MIN, TCR_CUT_MAX), Ordering::Relaxed);
}

pub fn step_tcr_cut(up: bool) {
    let v = tcr_cut_percent();
    set_tcr_cut_percent(if up { v.saturating_add(TCR_CUT_STEP) } else { v.saturating_sub(TCR_CUT_STEP) });
}

pub fn lc_enabled() -> bool {
    LC_ENABLED.load(Ordering::Relaxed)
}

pub fn set_lc_enabled(on: bool) {
    LC_ENABLED.store(on, Ordering::Relaxed);
}

pub fn abs_enabled() -> bool {
    ABS_ENABLED.load(Ordering::Relaxed)
}

pub fn set_abs_enabled(on: bool) {
    ABS_ENABLED.store(on, Ordering::Relaxed);
}

pub fn lc_rpm_percent() -> u32 {
    LC_RPM.load(Ordering::Relaxed)
}

pub fn set_lc_rpm_percent(v: u32) {
    LC_RPM.store(v.clamp(LC_RPM_MIN, LC_RPM_MAX), Ordering::Relaxed);
}

pub fn step_lc_rpm(up: bool) {
    let v = lc_rpm_percent();
    set_lc_rpm_percent(if up { v.saturating_add(LC_RPM_STEP) } else { v.saturating_sub(LC_RPM_STEP) });
}

pub fn tcr_active() -> bool {
    TCR_ACTIVE.load(Ordering::Relaxed)
}

pub fn lc_active() -> bool {
    LC_ACTIVE.load(Ordering::Relaxed)
}

/// Checks the control accessor and pedal write bytes; called once when the vehicle hook is installed.
pub(super) fn check(base: usize, size: usize) {
    let ok = |rva: usize, head: &[u8]| -> bool {
        if rva + head.len() > size {
            return false;
        }
        let mut buf = vec![0u8; head.len()];
        // SAFETY: inside the mapped image (checked above).
        if !super::read_bytes((base + rva) as u64, &mut buf) {
            return false;
        }
        buf == head
    };
    let control = ok(CONTROL_COMPONENT, &CONTROL_HEAD);
    let pedal = ok(PEDAL_WRITE, &PEDAL_HEAD);
    LC_OK.store(control && pedal, Ordering::Relaxed);
    tracing::info!(control, pedal, "horizon assists: launch control sites checked");
}

/// Sets the car the fast tick works on (None on foot or before the car has settled).
pub(super) fn set_car(car: Option<(Entity, u64)>) {
    *CAR.lock().unwrap_or_else(|e| e.into_inner()) = car;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LcState {
    Idle,
    Armed,
    Holding,
    Launched,
}

impl LcState {
    fn name(self) -> &'static str {
        match self {
            LcState::Idle => "idle",
            LcState::Armed => "armed",
            LcState::Holding => "holding",
            LcState::Launched => "launched",
        }
    }
}

/// The traction controller: a PID on the low-passed slip of the driven wheels with hysteresis and
/// an asymmetric output filter. `cut` is the share of engine power it keeps off (0..1).
///
/// Proportional band TCR_BAND over the limit asks a full cut, the derivative term damps a fast
/// spin-up (cuts before the slip has climbed), the integral trims the steady error (bounded by
/// TCR_INTEGRAL_MAX, so the TC power cut setting still moves the slip the controller settles at),
/// and the hysteresis keeps the controller from flickering at the limit. The cut is scaled by the
/// TC power cut setting and follows its target at a moderate pace both ways: a fast restore
/// re-spins the tyres, a hard attack overshoots into a cut-release cycle.
#[derive(Clone, Copy)]
struct SlipControl {
    /// Low-passed slip (0: no reading yet).
    slip: f32,
    /// Integral term (normalised cut, 0..1).
    integ: f32,
    /// Whether the controller holds (slip over the limit; released TCR_HYST under it).
    engaged: bool,
    /// Applied cut (0..1).
    cut: f32,
}

impl SlipControl {
    const IDLE: SlipControl = SlipControl { slip: 0.0, integ: 0.0, engaged: false, cut: 0.0 };

    /// One tick with the game's slip reading (`None`: off throttle, LC holding, or no reading),
    /// the slip limit and the most cut the settings allow.
    fn step(&mut self, slip: Option<f32>, limit: f32, cut_max: f32, dt: f32) {
        let mut target_u = 0.0f32;
        let mut controlling = false;
        if let Some(slip) = slip {
            // Low-pass the game's slip: one-frame spikes (gear shifts, kerbs) must not move the cut.
            let k = 1.0 - (-dt / TCR_SLIP_TAU).exp();
            let prev = self.slip;
            self.slip = if self.slip > 0.0 { self.slip + (slip - self.slip) * k } else { slip };
            let rate = if prev > 0.0 && dt > 1e-4 { (self.slip - prev) / dt } else { 0.0 };
            let error = self.slip - limit;
            if error > 0.0 {
                self.engaged = true;
            } else if error < -TCR_HYST {
                self.engaged = false;
            }
            if self.engaged {
                let p = (error / TCR_BAND).clamp(0.0, 1.0);
                // The integral only sees a bounded error and is capped at TCR_INTEGRAL_MAX: a long
                // burnout does not wind it up, and a small TC power cut cannot be cancelled by it.
                let integ = (self.integ + error.clamp(-0.4, 0.4) * dt / TCR_INTEGRAL_TIME).clamp(0.0, TCR_INTEGRAL_MAX);
                let d = (TCR_DERIVATIVE_TIME * rate).clamp(-0.5, 0.5);
                let u = (p + integ + d).clamp(0.0, 1.0);
                // Conditional integration: do not wind up while the cut is already saturated.
                if !(u >= 1.0 && error > 0.0) {
                    self.integ = integ;
                }
                target_u = u;
                controlling = true;
            }
        }
        if !controlling {
            // Off throttle, released or no slip reading: bleed the integral out.
            self.integ *= (-dt / TCR_RELEASE_TAU).exp();
            if self.integ < 0.001 {
                self.integ = 0.0;
            }
            self.engaged = false;
        }
        let target_cut = (target_u * cut_max).clamp(0.0, 1.0);
        let tau = if target_cut > self.cut { TCR_ATTACK_TAU } else { TCR_RELEASE_TAU };
        let k = 1.0 - (-dt / tau).exp();
        self.cut += (target_cut - self.cut) * k;
        if self.cut < 0.001 {
            self.cut = 0.0;
        }
    }

    fn reset(&mut self) {
        *self = Self::IDLE;
    }
}

/// The value SET_VEHICLE_CHEAT_POWER_INCREASE takes for an engine power factor (1.0 stock): the
/// game drives the engine with 1 + value, so stock is 0.0, a cut is negative and -1.0 is no drive.
fn power_increase(factor: f32) -> f32 {
    (factor - 1.0).max(-1.0)
}

struct State {
    car: Option<Entity>,
    control: Option<u64>,
    control_id: u32,
    last_tick: Option<Instant>,
    tc: SlipControl,
    tcr_active: bool,
    /// The menu's engine power multiplier in effect for this car (1.0 stock).
    base_power: f32,
    /// Power increase written by us: (vehicle, value written). The game applies 1 + value.
    power_written: Option<(Entity, f32)>,
    /// The car whose wheels' ABS gate bit we cleared: (entity, vehicle id), so leaving it can put
    /// ABS back — and only on that very car, while it is still there.
    abs_car: Option<(Entity, u32)>,
    lc_state: LcState,
    lc_until: Option<Instant>,
    lc_cooldown: Option<Instant>,
    logged_slip: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    car: None,
    control: None,
    control_id: 0,
    last_tick: None,
    tc: SlipControl::IDLE,
    tcr_active: false,
    base_power: 1.0,
    power_written: None,
    abs_car: None,
    lc_state: LcState::Idle,
    lc_until: None,
    lc_cooldown: None,
    logged_slip: false,
});

#[link(name = "user32")]
unsafe extern "system" {
    fn GetAsyncKeyState(v_key: i32) -> i16;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn LoadLibraryA(name: *const u8) -> *mut core::ffi::c_void;
    fn GetProcAddress(module: *mut core::ffi::c_void, name: *const u8) -> *const ();
}

#[repr(C)]
struct XInputState {
    packet: u32,
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
}

type XInputGetState = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

fn xinput() -> Option<XInputGetState> {
    use std::sync::OnceLock;
    static FN: OnceLock<Option<XInputGetState>> = OnceLock::new();
    *FN.get_or_init(|| {
        // SAFETY: loading the system XInput DLL and looking up its exported function.
        unsafe {
            for dll in [b"xinput1_4.dll\0".as_slice(), b"xinput1_3.dll\0", b"xinput9_1_0.dll\0"] {
                let h = LoadLibraryA(dll.as_ptr());
                if h.is_null() {
                    continue;
                }
                let p = GetProcAddress(h, b"XInputGetState\0".as_ptr());
                if !p.is_null() {
                    return Some(std::mem::transmute::<*const (), XInputGetState>(p));
                }
            }
        }
        None
    })
}

/// Raw physical inputs (keyboard W/Up, S/Down, Space; controller triggers), used by LC so the
/// player's own brake/throttle can still be told apart from the injected throttle.
fn raw_inputs() -> (f32, f32, bool) {
    let key = |vk: i32| -> bool {
        // SAFETY: querying a virtual key's state.
        unsafe { (GetAsyncKeyState(vk) as u16) & 0x8000 != 0 }
    };
    let keyboard_gas = key(0x57) || key(0x26); // W / Up
    let keyboard_brake = key(0x53) || key(0x28); // S / Down
    let keyboard_hand = key(0x20); // Space
    let mut gas: f32 = if keyboard_gas { 1.0 } else { 0.0 };
    let mut brake: f32 = if keyboard_brake { 1.0 } else { 0.0 };
    let mut hand = keyboard_hand;
    if let Some(f) = xinput() {
        for slot in 0..4u32 {
            let mut state = XInputState {
                packet: 0,
                buttons: 0,
                left_trigger: 0,
                right_trigger: 0,
                lx: 0,
                ly: 0,
                rx: 0,
                ry: 0,
            };
            // SAFETY: XInputGetState fills the state struct for the given slot.
            if unsafe { f(slot, &mut state) } == 0 {
                gas = gas.max(state.right_trigger as f32 / 255.0);
                brake = brake.max(state.left_trigger as f32 / 255.0);
                // A is the handbrake on the default pad layout.
                hand |= state.buttons & 0x1000 != 0;
                if gas > 0.01 || brake > 0.01 || hand {
                    break;
                }
            }
        }
    }
    (gas, brake, hand)
}

fn control_value(veh: Entity, key: u32) -> Option<f32> {
    let mut out = 0f32;
    let ptr = (&mut out as *mut f32) as u64;
    let r = call(super::GET_VEHICLE_CONTROL_INPUT, &[veh.0[0], veh.0[1], u64::from(key), ptr]).ok()?;
    (r[0] & 0xff != 0 && out.is_finite()).then_some(out)
}

/// (throttle, brake, handbrake) from the game, plus raw physical throttle, brake and handbrake.
fn inputs(veh: Entity) -> (f32, f32, f32, f32, f32, bool) {
    let raw_gas = control_value(veh, KEY_GAS).unwrap_or(0.0);
    let raw_brake = control_value(veh, KEY_BRAKE).unwrap_or(0.0);
    let raw_hand = control_value(veh, KEY_HANDBRAKE).unwrap_or(0.0);
    let gas = raw_gas.max(0.0);
    let brake = raw_brake.max(0.0).max((-raw_gas).max(0.0));
    let hand = raw_hand.max(0.0);
    let (k_gas, k_brake, k_hand) = raw_inputs();
    (gas, brake, hand, k_gas, k_brake, k_hand)
}

#[repr(C)]
struct PedalArgs {
    f: usize,
    control: u64,
    action: u64,
    pair: *const [f32; 2],
    one: i32,
    ms: i32,
}

unsafe extern "system" fn pedal_trampoline(args: *const PedalArgs, _: usize) -> u64 {
    // SAFETY: the caller's promise: the game's pedal write takes (control, action, pair, 1, ms).
    unsafe {
        let a = &*args;
        let f: unsafe extern "system" fn(usize, u64, *const [f32; 2], i32, i32) -> i64 =
            std::mem::transmute(a.f);
        f(a.control as usize, a.action, a.pair, a.one, a.ms) as u64
    }
}

fn pedal(control: u64, action: u64, value: f32, ms: i32) {
    let pair = [value, 0.0f32];
    let args = PedalArgs {
        f: super::BASE.load(Ordering::Relaxed) + PEDAL_WRITE,
        control,
        action,
        pair: &pair,
        one: 1,
        ms,
    };
    // SAFETY: pedal_trampoline forwards the game's pedal write under the route's guard; the pair
    // lives across the call.
    let _ = unsafe { super::guarded(pedal_trampoline as *const () as usize, &args as *const PedalArgs as usize, 0) };
}

fn control_component(id: u32) -> Option<u64> {
    let base = super::BASE.load(Ordering::Relaxed);
    // SAFETY: the game's component accessor at 0x4ec2d10, under the route's guard.
    let r = unsafe { super::guarded(base + CONTROL_COMPONENT, id as usize, 0) }.ok()?;
    (r > 0x10000).then_some(r)
}

/// The worst slip of the driven wheels, from the game's own per-wheel slip getter.
fn driven_slip(ptr: u64) -> Option<f32> {
    let id: u32 = read(ptr + 0x9c)?;
    let wc = super::handling::wheel_comp(id)?;
    let n: i32 = read(wc + 0x94)?;
    let arr: u64 = read(wc + 0x98)?;
    if !(1..=10).contains(&n) || arr < 0x10000 {
        return None;
    }
    let mut worst = 0.0f32;
    let mut found = false;
    for i in 0..n as u64 {
        let Some(w) = read::<u64>(arr + i * 8).filter(|&w| w > 0x10000) else { continue };
        let flags: u64 = read(w + 0x1198).unwrap_or(0);
        if flags & 0x10 == 0 {
            continue;
        }
        if let Some(s) = super::smoke::slip(w) {
            found = true;
            worst = worst.max(s);
        }
    }
    found.then_some(worst)
}

/// Sets or clears the ABS gate bit (`WHEEL_ABS_BIT` in each wheel info's flag word) on every wheel
/// of the car `id`. The wheel update checks that bit every frame (0x5192470: `and r13d, 0x100000`):
/// while it is clear the ABS state machine is not called at all, the ABS state is reset and the
/// brake force passes through unclamped. Returns whether the car's wheels were found.
fn apply_abs(id: u32, on: bool) -> bool {
    let Some(wc) = super::handling::wheel_comp(id) else { return false };
    let n: i32 = read(wc + 0x94).unwrap_or(0);
    let arr: u64 = read(wc + 0x98).unwrap_or(0);
    if !(1..=10).contains(&n) || arr < 0x10000 {
        return false;
    }
    let mut found = false;
    for i in 0..n as u64 {
        let Some(w) = read::<u64>(arr + i * 8).filter(|&w| w > 0x10000) else { continue };
        found = true;
        let Some(flags) = read::<u64>(w + WHEEL_FLAGS) else { continue };
        let want = if on { flags | WHEEL_ABS_BIT } else { flags & !WHEEL_ABS_BIT };
        if want != flags {
            // SAFETY: the wheel info's flag word was just read at this address.
            unsafe { ((w + WHEEL_FLAGS) as *mut u64).write_unaligned(want) };
        }
    }
    found
}

/// Puts the engine power back to the menu's tune (1.0 stock) before letting go of the car: the
/// value is an increase over stock, so the stock tune is 0.0, not 1.0.
fn restore_power(st: &mut State) {
    if let Some((veh, written)) = st.power_written.take() {
        let base = power_increase(st.base_power);
        // Only write to a vehicle that is still there: the entity may have been removed since.
        if (written - base).abs() > 1e-3 && super::handling::vehicle_ptr(veh).is_some() {
            let _ = call(super::SET_VEHICLE_CHEAT_POWER_INCREASE, &[veh.0[0], veh.0[1], f(base)]);
        }
    }
}

fn reset(st: &mut State) {
    restore_power(st);
    // ABS switched off by us: put the gate bit back on the very car it was cleared on, and only
    // while that car is still there: a stale id may belong to another vehicle (or nothing) once
    // the old one is gone.
    if let Some((veh, id)) = st.abs_car.take() {
        let same_car = super::handling::vehicle_ptr(veh).and_then(|p| read::<u32>(p + 0x9c)) == Some(id);
        if same_car {
            apply_abs(id, true);
        }
    }
    st.car = None;
    st.control = None;
    st.control_id = 0;
    st.last_tick = None;
    st.tc.reset();
    st.tcr_active = false;
    st.base_power = 1.0;
    st.lc_state = LcState::Idle;
    st.lc_until = None;
    st.lc_cooldown = None;
    st.logged_slip = false;
    TCR_ACTIVE.store(false, Ordering::Relaxed);
    LC_ACTIVE.store(false, Ordering::Relaxed);
}

/// Writes the engine power factor (1.0 stock) through SET_VEHICLE_CHEAT_POWER_INCREASE as an
/// increase over stock (see [`power_increase`]).
///
/// The native stores the value in the vehicle's control component (0x4ec2d10 + 0x78, through a
/// read-modify-write of its input struct), the per-frame inputs the game refreshes itself: a value
/// written once is gone by the next frame, so a non-stock value is written on every tick. Stock is
/// written once, to put back a value we wrote.
fn apply_power(st: &mut State, veh: Entity, factor: f32) {
    let value = power_increase(factor);
    if st.power_written.is_none() && value.abs() < 0.001 {
        return;
    }
    if call(super::SET_VEHICLE_CHEAT_POWER_INCREASE, &[veh.0[0], veh.0[1], f(value)]).is_ok() {
        st.power_written = if value.abs() < 0.001 { None } else { Some((veh, value)) };
    }
}

/// The fast assist tick: about 60 Hz, called from veh_tick on the game's script thread.
pub(super) fn fast_tick() {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| now.duration_since(t) < Duration::from_millis(12)) {
            return;
        }
        *last = Some(now);
    }
    let car = *CAR.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let Some((veh, ptr)) = car else {
        if st.car.is_some() || st.power_written.is_some() || st.abs_car.is_some() || st.tcr_active || st.lc_state != LcState::Idle {
            reset(&mut st);
        }
        return;
    };
    if st.car != Some(veh) {
        reset(&mut st);
        st.car = Some(veh);
    }
    let dt = st.last_tick.map_or(0.016, |t| now.duration_since(t).as_secs_f32().clamp(0.0, 0.1));
    st.last_tick = Some(now);

    let id: u32 = read(ptr + 0x9c).unwrap_or(0);
    let has_wheels = id != 0 && super::handling::wheel_comp(id).is_some();
    // ABS switch: the game only calls the ABS state machine while the wheels' ABS gate bit is set,
    // so the switch clears that bit on the player's car (and puts it back when on). While ABS is on
    // and we never cleared the bit there is nothing to do; while it is off the clear is repeated
    // every tick because the game re-derives the bit whenever the wheels are set up again.
    let abs_on = abs_enabled();
    if has_wheels && (!abs_on || st.abs_car.is_some()) {
        if apply_abs(id, abs_on) {
            st.abs_car = if abs_on { None } else { Some((veh, id)) };
        }
    }
    // The menu's engine power tune goes through the cheat power native, which is written every
    // tick below: the game refreshes the control inputs each frame, so a value written once is
    // gone by the next one. Only the power the tune has actually given this vehicle is taken
    // (once its settle has passed): a new car stands at stock until its own tune is applied, never
    // on the previous car's multiplier.
    if let Some(power) = super::tuned_power(veh) {
        st.base_power = power;
    }
    // Nothing else to do for the default settings (TCR and LC both off): skip the input reads, the
    // telemetry read and the XInput poll, and just keep the engine power tune applied.
    if !tcr_enabled() && !lc_enabled() {
        st.tc.reset();
        if st.lc_state != LcState::Idle {
            st.lc_state = LcState::Idle;
            st.lc_until = None;
            st.lc_cooldown = None;
        }
        if st.tcr_active {
            st.tcr_active = false;
            TCR_ACTIVE.store(false, Ordering::Relaxed);
        }
        LC_ACTIVE.store(false, Ordering::Relaxed);
        let base_power = st.base_power;
        apply_power(&mut st, veh, base_power);
        return;
    }
    if st.control.is_none() && LC_OK.load(Ordering::Relaxed) && id != 0 && st.control_id != id {
        st.control_id = id;
        st.control = control_component(id);
    }
    let live = super::handling::live(veh);
    let speed = super::vehicle_speed().unwrap_or(f32::NAN);
    let (gas_game, brake_game, hand_game, gas_raw, brake_raw, hand_raw) = inputs(veh);
    let throttle = gas_game.max(gas_raw);
    let brake = brake_game.max(brake_raw);
    let handbrake = hand_game.max(if hand_raw { 1.0 } else { 0.0 });

    let rpm = live.as_ref().map_or(0.0, |l| l.rpm);
    let redline = live.as_ref().map_or(0.0, |l| l.redline);
    let gear = live.as_ref().map_or(0, |l| l.gear);
    let rpm_share = if redline > 500.0 { (rpm / redline).clamp(0.0, 1.5) } else { 0.0 };

    // ---- Launch control -------------------------------------------------------------------
    let mut lc_active = false;
    if lc_enabled() && LC_OK.load(Ordering::Relaxed) && has_wheels {
        let target = lc_rpm_percent() as f32 / 100.0;
        let brake_held = brake >= 0.25 || handbrake >= 0.25;
        let slow = speed.is_finite() && speed <= 2.5;
        let prev = st.lc_state;
        match prev {
            LcState::Launched => {
                let launched_gas = gas_raw >= 0.25 || gas_game >= 0.25;
                let ended = !launched_gas || !speed.is_finite() || speed > 10.0 || st.lc_until.is_some_and(|t| now >= t);
                if ended {
                    st.lc_state = LcState::Idle;
                    st.lc_cooldown = Some(now + Duration::from_millis(150));
                } else {
                    lc_active = true;
                }
            }
            LcState::Idle => {
                let cooled = st.lc_cooldown.is_none_or(|t| now >= t);
                if cooled && st.control.is_some() && brake_held && throttle >= 0.25 && slow && gear >= 1 {
                    st.lc_state = LcState::Armed;
                    st.lc_cooldown = None;
                }
            }
            LcState::Armed | LcState::Holding => {
                if !brake_held {
                    if throttle >= 0.25 || gas_raw >= 0.25 {
                        st.lc_state = LcState::Launched;
                        st.lc_until = Some(now + Duration::from_secs(2));
                        lc_active = true;
                        if let Some(control) = st.control {
                            pedal(control, PEDAL_GAS, 1.0, 55);
                        }
                    } else {
                        st.lc_state = LcState::Idle;
                        st.lc_cooldown = Some(now + Duration::from_millis(150));
                    }
                } else if !slow || gear < 1 {
                    st.lc_state = LcState::Idle;
                    st.lc_cooldown = Some(now + Duration::from_millis(150));
                } else {
                    lc_active = true;
                    let on = rpm_share < target;
                    if let Some(control) = st.control {
                        pedal(control, PEDAL_GAS, if on { 1.0 } else { 0.0 }, 55);
                    }
                    st.lc_state = if rpm_share < target - 0.04 { LcState::Armed } else { LcState::Holding };
                }
            }
        }
        if st.lc_state != prev {
            tracing::info!(
                from = prev.name(),
                to = st.lc_state.name(),
                rpm,
                redline,
                rpm_share,
                throttle,
                brake,
                handbrake,
                speed,
                gear,
                "horizon assists: LC"
            );
        }
    } else if st.lc_state != LcState::Idle {
        st.lc_state = LcState::Idle;
        st.lc_until = None;
        st.lc_cooldown = None;
    }
    LC_ACTIVE.store(lc_active, Ordering::Relaxed);

    // ---- Traction control ----------------------------------------------------------------
    // The controller (SlipControl) runs while the throttle is on and LC is not holding the engine;
    // off throttle or without a slip reading it bleeds its cut out.
    let limit = 1.0 + tcr_slip_percent() as f32 / 100.0;
    let cut_max = tcr_cut_percent() as f32 / 100.0;
    let runs = tcr_enabled() && has_wheels && throttle >= 0.05 && !matches!(st.lc_state, LcState::Armed | LcState::Holding);
    let slip = runs.then(|| driven_slip(ptr)).flatten();
    if !st.logged_slip && slip.is_some() {
        st.logged_slip = true;
        tracing::info!(slip = ?slip, limit = tcr_slip_percent(), cut = tcr_cut_percent(), "horizon assists: TCR sees driven wheels");
    }
    if tcr_enabled() {
        st.tc.step(slip, limit, cut_max, dt);
    } else {
        st.tc.reset();
    }
    let tcr_active = tcr_enabled() && st.tc.cut > 0.01;
    if tcr_active != st.tcr_active {
        let slip = driven_slip(ptr).unwrap_or(f32::NAN);
        tracing::info!(
            active = tcr_active,
            cut = st.tc.cut,
            slip,
            slip_filtered = st.tc.slip,
            integ = st.tc.integ,
            throttle,
            speed,
            "horizon assists: TCR"
        );
        st.tcr_active = tcr_active;
    }
    TCR_ACTIVE.store(tcr_active, Ordering::Relaxed);
    // Actuator: the throttle override only. `cut` (0..1) is the share of throttle (drive) the
    // controller takes off, so the throttle target is `base x (1 - cut)`. The control component's
    // short-lived gas input outranks the player's own throttle while it lasts, so writing the cut
    // throttle every tick holds the engine back. The target is scaled from the physical input
    // when there is one (the game reports the injected value back through the control input, and
    // scaling that would wind the throttle to nothing).
    let leave = (1.0 - st.tc.cut).clamp(0.0, 1.0);
    if tcr_active {
        if let Some(control) = st.control {
            let base = if gas_raw >= 0.05 { gas_raw } else { throttle };
            let target = (base * leave).clamp(0.0, 1.0);
            pedal(control, PEDAL_GAS, target, 55);
        }
    }
    if tcr_active {
        static HOLD_LOG: Mutex<Option<Instant>> = Mutex::new(None);
        let mut last = HOLD_LOG.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_none_or(|t| now.duration_since(t) >= Duration::from_millis(200)) {
            *last = Some(now);
            tracing::info!(
                cut = st.tc.cut,
                leave,
                slip = ?slip,
                slip_filtered = st.tc.slip,
                integ = st.tc.integ,
                throttle,
                speed,
                rpm,
                "horizon assists: TCR holding"
            );
        }
    }
    let base_power = st.base_power;
    apply_power(&mut st, veh, base_power);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_power_value_is_an_increase_over_stock() {
        // The game drives the engine with 1 + value: stock is 0, a cut is negative, no drive is -1.
        assert_eq!(power_increase(1.0), 0.0);
        assert!((power_increase(0.5) + 0.5).abs() < 1e-6);
        assert!((power_increase(1.5) - 0.5).abs() < 1e-6);
        assert_eq!(power_increase(0.0), -1.0);
        assert_eq!(power_increase(-3.0), -1.0);
    }

    #[test]
    fn the_slip_controller_cuts_above_the_limit_and_lets_go_below_it() {
        let mut tc = SlipControl::IDLE;
        let dt = 0.012;
        // Spinning well over the 1.15 limit: the cut builds up.
        for _ in 0..20 {
            tc.step(Some(2.5), 1.15, 1.0, dt);
        }
        assert!(tc.cut > 0.5, "cut {}", tc.cut);
        // Grip back (slip 0.9): the cut and the integral are bled off completely.
        for _ in 0..200 {
            tc.step(Some(0.9), 1.15, 1.0, dt);
        }
        assert_eq!(tc.cut, 0.0);
        assert_eq!(tc.integ, 0.0);
    }

    #[test]
    fn the_slip_controller_holds_near_the_limit() {
        // A toy wheel: slip grows with the power over the grip level (0.45) and falls under it.
        let mut tc = SlipControl::IDLE;
        let dt = 0.016;
        let (mut slip, mut power) = (0.0f32, 1.0f32);
        let mut worst = 0.0f32;
        for i in 0..400 {
            slip = (slip + 7.0 * (power - 0.45) * dt).max(0.0);
            tc.step(Some(slip), 1.15, 1.0, dt);
            power = 1.0 - tc.cut;
            if i > 200 {
                worst = worst.max(slip);
            }
        }
        assert!(worst < 1.35, "late slip {worst}");
        assert!((power - 0.45).abs() < 0.05, "power {power}");
    }

    #[test]
    fn the_cut_setting_and_the_slip_limit_move_the_slip_it_settles_at() {
        // Same toy wheel, a harder one (grip 0.45, 20 slip/s per unit of power over grip): the
        // late mean slip of the controller for a given slip limit and TC power cut.
        let steady = |limit: f32, cut_max: f32| -> f32 {
            let mut tc = SlipControl::IDLE;
            let dt = 0.016;
            let (mut slip, mut power) = (0.0f32, 1.0f32);
            let (mut sum, mut n) = (0.0f32, 0);
            for i in 0..500 {
                slip = (slip + 20.0 * (power - 0.45) * dt).min(12.0).max(0.0);
                tc.step(Some(slip), limit, cut_max, dt);
                power = 1.0 - tc.cut;
                if i > 300 {
                    sum += slip;
                    n += 1;
                }
            }
            sum / n as f32
        };
        let full = steady(1.15, 1.0);
        let half = steady(1.15, 0.5);
        let loose = steady(1.6, 1.0);
        // Full authority holds the limit (this wheel needs a 55% cut); half the authority lets the
        // slip run away; a looser limit settles higher.
        assert!(full < 1.35, "full {full}");
        assert!(half > full + 0.5, "half {half} vs full {full}");
        assert!(loose > full + 0.2, "loose {loose} vs full {full}");
    }
}
