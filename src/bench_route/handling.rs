//! HORIZON handling (experimental): the player's car's handling values, edited in memory.
//!
//! A car's handling is a set of typed components (chassis, wheels, suspension, downforce, ...) laid out as in
//! the handling PSO. Stock cars point into the shared loaded data, so before an edit the component is cloned
//! (its vtable's Clone, as the game does for a car with upgrades) and the car's component table is pointed at
//! the copy: other cars of the model are left alone. See `~/modref/handling-re/REPORT.md` (2026-12-07).
//!
//! The path: the vehicle (from its script handle, as GET_ENTITY_MODEL's handler resolves it, under the
//! natives' lock), its entity id (+0x9c), the wheel component (`get_veh_wheel_comp`), the first wheel object
//! (+0x98, twice), its component table (+0x1168): pointer array +0x18, group count +0x20, groups +0x28 (0x90
//! bytes: 16 control bytes, then 16 slots {u32 key, u32 index}). Components are told apart by their vtables.
//!
//! The wheels cache pointers to the components they were set up from, so after an edit they are set up again
//! (the game's own wheel re-setup, `resetup`). The body's mass comes from the model's base record, not the
//! car's own: not edited here.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::{BASE, Entity, Pages, guarded, readable};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Offsets from the image base (build 1.0.2.1).
const RESOLVE_ENTITY: usize = 0xc5_1680;
const NATIVE_LOCK: usize = 0xaad_44e0;
const LOCK_ENTER: usize = 0x4b40;
const LOCK_LEAVE: usize = 0x4d9_dab0;
const GET_WHEEL_COMP: usize = 0x515_d910;
/// The handling component container (entity id → object; +0x60: "wheels need setting up again").
const HANDLING_CONTAINER: usize = 0x4fe_37f0;
/// The game's wheel refresh (wheel component, full): clears the wheels' cached component pointers and sets
/// wheels and axles up again from the current components.
const WHEEL_RESETUP: usize = 0x58e_5200;
const VT_CHASSIS: usize = 0x655_9480;
const VT_DOWNFORCE: usize = 0x655_94a0;
const VT_WHEELS: usize = 0x655_94c0;
const VT_SUSPENSION: usize = 0x655_94e0;
const VT_DRIVETRAIN: usize = 0x655_9520;
/// EngineHandlingData (read only, for the power chart): the torque curve object is at +0x10 and peak
/// torque at +0x20.
const VT_ENGINE: usize = 0x655_9500;
/// The gearbox update (build 1.0.2.1): its first argument is the transmission's runtime object. Nothing on
/// the vehicle side points at that object, so it is learned here, once.
const GEARBOX_UPDATE: usize = 0x519_9c60;
/// The update's head: `push r15; push r14; push r13`.
const GEARBOX_HEAD: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x41, 0x55];
/// The engine / transmission component accessors (entity id → component), with their first bytes as
/// Kerosene checks them for this build.
const ENGINE_COMPONENT: usize = 0x505_72a0;
const GEARBOX_COMPONENT: usize = 0x505_6860;
const ACCESSOR_HEAD: [u8; 16] = [
    0x89, 0xc8, 0x25, 0x00, 0x00, 0x3e, 0x00, 0x3d, 0x00, 0x00, 0x04, 0x00, 0x75, 0x3a, 0x81, 0xe1,
];
/// Whether each accessor above is where this build has it (checked once, when the image is mapped).
static ENGINE_OK: AtomicBool = AtomicBool::new(false);
static GEARBOX_OK: AtomicBool = AtomicBool::new(false);

/// Our copy of the update's displaced head, then a jump back into it (0: not hooked).
static GEARBOX_TRAMPOLINE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// The transmission object the update last saw (any vehicle: the owner is checked where it is read).
static GEARBOX_SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// The transmission object already logged.
#[cfg(feature = "debug")]
static GEARBOX_LOGGED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What the menu asks of the player's car: multipliers of the car's own (1: stock), and set values where
/// `Some`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Handling {
    /// Multipliers of the car's own tyre peak and sliding grip, an axle each (0: the front axle). The wheels
    /// component's tyre table holds one entry per axle (two on every car logged so far), so this is as split
    /// as the game's own data allows: there is no per-surface grip in the handling components.
    pub grip_front: f32,
    pub grip_rear: f32,
    pub steer: f32,
    pub brake: f32,
    pub handbrake: f32,
    /// Multipliers of the car's own bump (compression) damping (+0x08), an axle each (0: the front axle).
    pub bump_front: f32,
    pub bump_rear: f32,
    /// Multipliers of the car's own rebound damping (+0x0c), an axle each (0: the front axle).
    pub rebound_front: f32,
    pub rebound_rear: f32,
    /// TEST: multipliers of the two per-axle vertical spring coefficients (+0xb4 and +0xb8), an axle each
    /// (0: the front axle).
    pub spring_a_front: f32,
    pub spring_a_rear: f32,
    pub spring_b_front: f32,
    pub spring_b_rear: f32,
    pub mass: f32,
    /// Multipliers of the car's own downforce coefficients, an axle each (0: the front axle).
    pub downforce_front: f32,
    pub downforce_rear: f32,
    /// Multiplier of the car's own air drag coefficient (the chassis' +0x0c).
    pub drag: f32,
    // Ride height is selected through the game's suspension items (`stance`), not a raw component offset.
    /// Share of braking at the front (0 to 1).
    pub brake_bias: Option<f32>,
    /// Share of drive at the front (0 RWD, 1 FWD).
    pub drive_bias: Option<f32>,
    /// The front axle's drive setup as the game keeps it: coupling (+0x70), preload (+0x74), lock (+0x78)
    /// and axle drive (+0x114). None keeps the car's own, or the AWD set the power split puts in.
    pub front_drive: [Option<f32>; 4],
    /// Multipliers of the car's own front / rear drive grip (+0x88, +0x8c).
    pub drive_grip_front: f32,
    pub drive_grip_rear: f32,
    /// Multiplier of every forward gear: the final drive (1: the car's own; above: shorter, below: longer).
    pub final_drive: f32,
    /// Per forward gear (the first gear first): multiplier of that gear's own ratio.
    pub ratios: [f32; 8],
    /// The engine speed the gearbox shifts up at, RPM (None: the car's own). Applied as a share of the
    /// engine's redline to the handling data's up-shift field (+0x5c, vehiclehandling.zmt 0x138D6563).
    pub shift_point: Option<f32>,
    /// Share of traction at the front (0 to 1).
    pub traction_bias: Option<f32>,
    /// Low-speed traction loss multiplier (wheels +0x108).
    pub low_speed_traction_loss: Option<f32>,
    /// Share of ABS braking at the front (0 to 1).
    pub abs_bias: Option<f32>,
    /// Suspension upper travel limits, cm, an axle each (0: the front axle).
    pub travel_up_front: Option<f32>,
    pub travel_up_rear: Option<f32>,
    /// Suspension lower travel limits, cm (negative), an axle each.
    pub travel_down_front: Option<f32>,
    pub travel_down_rear: Option<f32>,
    /// Centre of mass longitudinal offset and height, cm.
    pub com_long: Option<f32>,
    pub com_height: Option<f32>,
    /// Inertia multipliers (x, y, z).
    pub inertia: [Option<f32>; 3],
    /// Upshift and downshift delay, ms.
    pub shift_up_delay: Option<f32>,
    pub shift_down_delay: Option<f32>,
}

/// RPM in a radian a second (the gearbox tables are angular speeds).
pub const RPM_PER_RAD_S: f32 = 60.0 / std::f32::consts::TAU;

/// The handling data's up-shift point: the share of the engine's redline the gearbox shifts up at
/// (vehiclehandling.zmt field 0x138D6563, +0x5c; 0.9 on a banshee, above 1 never shifts).
const UPSHIFT_FIELD: u64 = 0x5c;
/// A shift point is kept below the redline (at the redline the limiter holds the engine there and the
/// gearbox would not shift up) and above a share that still lets the engine pull.
pub const SHIFT_POINT_MIN_FACTOR: f32 = 0.45;
pub const SHIFT_POINT_MAX_FACTOR: f32 = 0.98;

/// The RPM range a shift point may be set to for a car whose redline is `redline` (RPM), rounded
/// inward to 100 RPM steps.
pub fn shift_point_bounds(redline: f32) -> (f32, f32) {
    let redline = if redline.is_finite() && redline > 1000.0 { redline } else { 7000.0 };
    let lo = ((redline * SHIFT_POINT_MIN_FACTOR).max(1000.0) / 100.0).ceil() * 100.0;
    let hi = ((redline * SHIFT_POINT_MAX_FACTOR) / 100.0).floor() * 100.0;
    (lo, hi.max(lo + 100.0))
}

pub const STOCK: Handling = Handling {
    grip_front: 1.0,
    grip_rear: 1.0,
    steer: 1.0,
    brake: 1.0,
    handbrake: 1.0,
    bump_front: 1.0,
    bump_rear: 1.0,
    rebound_front: 1.0,
    rebound_rear: 1.0,
    spring_a_front: 1.0,
    spring_a_rear: 1.0,
    spring_b_front: 1.0,
    spring_b_rear: 1.0,
    mass: 1.0,
    downforce_front: 1.0,
    downforce_rear: 1.0,
    drag: 1.0,
    brake_bias: None,
    drive_bias: None,
    front_drive: [None; 4],
    drive_grip_front: 1.0,
    drive_grip_rear: 1.0,
    final_drive: 1.0,
    ratios: [1.0; 8],
    shift_point: None,
    traction_bias: None,
    low_speed_traction_loss: None,
    abs_bias: None,
    travel_up_front: None,
    travel_up_rear: None,
    travel_down_front: None,
    travel_down_rear: None,
    com_long: None,
    com_height: None,
    inertia: [None; 3],
    shift_up_delay: None,
    shift_down_delay: None,
};

/// The car's own values, for the menu to show.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stock {
    pub steer_deg: f32,
    pub brake_bias: f32,
    pub drive_bias: f32,
    pub mass_kg: f32,
    /// The transmission's forward gear count (0 until its object has been seen).
    pub gears: u32,
    /// Per forward gear: the car's own ratio.
    pub ratios: [f32; 8],
    /// The engine's redline, RPM (0: not known yet).
    pub redline: f32,
    /// The engine's peak torque, N·m (0: not known yet).
    pub peak_torque: f32,
    /// The engine's torque curve as (rpm, share of peak), up to 32 points.
    pub torque_curve: [(f32, f32); 32],
    pub torque_curve_len: u8,
    /// The car's own up-shift point, RPM (its handling data's up-shift share times the redline; 0: not known).
    pub shift_point: f32,
    /// The front axle's drive setup (coupling, preload, lock, axle drive), as the car carries it.
    pub front_drive: [f32; 4],
    /// The car's own front / rear drive grip (+0x88, +0x8c).
    pub drive_grip: [f32; 2],
    /// The car's own final drive (the drivetrain component's +0x18).
    pub final_drive: f32,
    /// The car's own tyre radius, metres (the front wheel's +0x1290).
    pub tyre_radius: f32,
    /// The car's own front / rear tyre widths, metres (the wheels' +0x1298).
    pub tyre_width_front: f32,
    pub tyre_width_rear: f32,
    /// The car's own front share of traction and ABS.
    pub traction_bias: f32,
    pub abs_bias: f32,
    /// The car's own low-speed traction loss multiplier.
    pub low_speed_traction_loss: f32,
    /// The car's own suspension upper / lower travel limits, cm, front then rear.
    pub travel_up_cm: [f32; 2],
    pub travel_down_cm: [f32; 2],
    /// The car's own centre of mass longitudinal offset and height, cm.
    pub com_long_cm: f32,
    pub com_height_cm: f32,
    /// The car's own inertia multipliers (x, y, z).
    pub inertia: [f32; 3],
    /// The car's own upshift / downshift delay, ms.
    pub shift_up_ms: f32,
    pub shift_down_ms: f32,
}

#[derive(Clone, Copy)]
struct Comps {
    chassis: Option<u64>,
    wheels: Option<u64>,
    suspension: Option<u64>,
    downforce: Option<u64>,
    drivetrain: Option<u64>,
    /// EngineHandlingData: read only, never cloned or edited.
    engine: Option<u64>,
}

impl Comps {
    fn same(&self, other: &Comps) -> bool {
        self.chassis == other.chassis
            && self.wheels == other.wheels
            && self.suspension == other.suspension
            && self.downforce == other.downforce
            && self.drivetrain == other.drivetrain
            && self.engine == other.engine
    }
}

/// One car's stock values (read from its components before any edit).
#[derive(Clone, Default)]
struct Own {
    mass: f32,
    steer: f32,
    drive_bias: f32,
    brake: f32,
    brake_bias: f32,
    handbrake: f32,
    /// Per tyre entry: (peak, sliding).
    tyres: Vec<(f32, f32)>,
    /// The wheels block's drive shares and front axle drive setup: +0x64, +0x68, +0x70, +0x74, +0x78,
    /// +0x114. A car that drives one axle only has zeros in +0x70..+0x78 and +0x114 (2026-12-20 dump:
    /// the AWD car 0.48/1.52/0.7/0.7/1.0/0.5, the rear-drive cars 0/1/0/0/0/0).
    awd: [f32; 6],
    /// The car's own front / rear drive grip (+0x88, +0x8c).
    drive_grip: [f32; 2],
    /// Per suspension axle: (comp damp, rebound damp, upper, lower, raise, spring +0xb4, spring +0xb8).
    axles: Vec<[f32; 7]>,
    /// The engine's redline, RPM (0 when the engine was not readable).
    redline: f32,
    /// The engine's peak torque, N·m (+0x20) and its torque curve as (rpm, share of peak).
    peak_torque: f32,
    torque_curve: Vec<(f32, f32)>,
    /// The handling data's own up-shift share (+0x5c).
    shift_point: f32,
    /// The downforce component's two coefficients, the front axle first, and its last fields (probe only).
    downforce: [f32; 2],
    /// The chassis' air drag coefficient (+0x0c).
    drag: f32,
    /// The car's own final drive (drivetrain +0x18).
    final_drive: f32,
    /// The car's own tyre radius, metres (front wheel +0x1290).
    tyre_radius: f32,
    /// The car's own front / rear tyre widths, metres (wheels +0x1298).
    tyre_width_front: f32,
    tyre_width_rear: f32,
    /// The car's own front rim radius, metres (front wheel +0x1294).
    rim_radius: f32,
    /// Wheels: traction bias (+0x100), low-speed traction loss (+0x108), ABS bias (+0xdc).
    traction_bias: f32,
    low_speed_traction_loss: f32,
    abs_bias: f32,
    /// Chassis: centre of mass longitudinal offset and height (+0x24, +0x28), inertia multipliers (+0x30..+0x38).
    com: [f32; 2],
    inertia: [f32; 3],
    /// Drivetrain: upshift / downshift delay in seconds (+0x84, +0x88).
    shift_up_delay: f32,
    shift_down_delay: f32,
    /// The car's transmission object, once the hook has seen it, with its tables as they were.
    gearbox: u64,
    gears: u32,
    ratios: Vec<f32>,
}

/// The stock values remembered for a vehicle instance, with the components they were read from (or
/// that the tune was written into). A car re-entered in the same session keeps the components our tune
/// was written into; reading those again would report the tune as the car's own.
#[derive(Clone)]
struct StockRecord {
    ptr: u64,
    id: u32,
    comps: Comps,
    own: Own,
    /// The components carry a tune of ours: re-entering must write the saved tune over the stock
    /// values again, even where the saved tune is stock, or the old values stay on the car.
    tuned: bool,
}

static STOCK_RECORDS: Mutex<Vec<StockRecord>> = Mutex::new(Vec::new());

fn remembered_stock(ptr: u64, id: u32, comps: &Comps) -> Option<(Own, bool)> {
    let records = STOCK_RECORDS.lock().unwrap_or_else(|e| e.into_inner());
    records
        .iter()
        .find(|r| r.ptr == ptr && r.id == id && r.comps.same(comps))
        .map(|r| (r.own.clone(), r.tuned))
}

fn remember_stock(ptr: u64, id: u32, comps: &Comps, own: &Own) {
    let mut records = STOCK_RECORDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = records.iter_mut().find(|r| r.ptr == ptr && r.id == id) {
        // Keep the stock gearbox ratios already learned if this read has none (a component rebuild
        // reads the drivetrain's ratios but not the transmission object's).
        let (ratios, gears) = (r.own.ratios.clone(), r.own.gears);
        r.comps = *comps;
        r.own = own.clone();
        if r.own.ratios.is_empty() && !ratios.is_empty() {
            r.own.ratios = ratios;
            r.own.gears = gears;
        }
        return;
    }
    if records.len() >= 64 {
        records.remove(0);
    }
    records.push(StockRecord { ptr, id, comps: *comps, own: own.clone(), tuned: false });
}

fn remember_flags(ptr: u64, id: u32, tuned: bool) {
    let mut records = STOCK_RECORDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = records.iter_mut().find(|r| r.ptr == ptr && r.id == id) {
        r.tuned = tuned;
    }
}

fn remember_gearbox_stock(ptr: u64, id: u32, own: &Own) {
    let mut records = STOCK_RECORDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = records.iter_mut().find(|r| r.ptr == ptr && r.id == id) {
        r.own.ratios = own.ratios.clone();
        r.own.gears = own.gears;
    }
}

/// The components changed (they were made the car's own): keep the remembered stock for the new
/// pointers, so re-entering the car still finds it.
fn remember_comps(ptr: u64, id: u32, comps: &Comps) {
    let mut records = STOCK_RECORDS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = records.iter_mut().find(|r| r.ptr == ptr && r.id == id) {
        r.comps = *comps;
    }
}

struct Car {
    vehicle: Entity,
    ptr: u64,
    /// The entity id read from `ptr` (+0x9c): a script handle can be handed to another vehicle, and the
    /// cached object would then be a stale one.
    id: u32,
    own: Own,
    /// The components as the car's table held them the last time the table was read (before an edit):
    /// REDLINE reads it at every edit, which is what keeps a tune from being written into a copy the game
    /// has already put aside.
    comps: Comps,
    /// The table's slots as they were read then, for making the components the car's own.
    slots: Vec<(u64, u64)>,
    /// The slots of the components the tune is written into, with the component each held when the tune
    /// was written: the game can replace them, and then the tune is no longer in the car.
    watch: Vec<(u64, u64)>,
    /// Components already made the car's own (cloned).
    owned: Vec<u64>,
    applied: Option<Handling>,
    /// When the wheels are set up again (a burst of edits is left to settle first).
    resetup_at: Option<Instant>,
    /// The tune the wheels were last set up from: the same values again ask for no second set-up.
    resetup_for: Option<Handling>,
    /// The game replaced the handling components because of an edit of its own (a height item, an
    /// upgrade): the wheels must be bound to the new components once the tune is back in.
    rebind: bool,
    /// The car was entered still carrying a tune of ours: the saved tune has to be written over the
    /// stock values in full, even the parts that are stock in the saved tune.
    carried_tune: bool,
    /// When the wheels were last set up: a rebuild right after it is its own echo, not an edit.
    set_up_at: Option<Instant>,
    /// How far the read of this car has got (a stage a look).
    stage: Stage,
    /// When the car's own values were read (the gearbox tables may still be on their way).
    stock_at: Option<Instant>,
}

/// How far the read of a car has got: its object, its component table, its own values, then ready to edit.
/// A whole read in one tick is what stalled the script thread when a car was entered (2026-12-22: 246 ms of
/// the game's script time, a 208 ms gap in the presents).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Object,
    Table,
    Own,
    Ready,
}

impl Car {
    fn new(vehicle: Entity) -> Car {
        Car {
            vehicle,
            ptr: 0,
            id: 0,
            own: Own::default(),
            comps: Comps { chassis: None, wheels: None, suspension: None, downforce: None, drivetrain: None, engine: None },
            slots: Vec::new(),
            watch: Vec::new(),
            owned: Vec::new(),
            applied: None,
            resetup_at: None,
            resetup_for: None,
            rebind: false,
            carried_tune: false,
            set_up_at: None,
            stage: Stage::Object,
            stock_at: None,
        }
    }
}

/// How long the edits are left to settle before the wheels are set up again: the game's re-setup is what
/// costs a frame, so a held slider pays it once, at the end.
const RESETUP_AFTER: Duration = Duration::from_millis(500);

static WANT: Mutex<(Handling, u64)> = Mutex::new((STOCK, 0));
static CAR: Mutex<Option<Car>> = Mutex::new(None);
static STOCK_SEEN: Mutex<Option<Stock>> = Mutex::new(None);
/// The current car's own values are read and its gearbox tables have been seen (or the wait timed out):
/// the menu shows its full list only then.
static READY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The current car has no handling components this mod can tune.
static FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static LAST: Mutex<Option<Instant>> = Mutex::new(None);
/// The last "values written" line: a held slider applies ten times a second, and every line is a file
/// write on the game's own script thread.
static WRITTEN_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// The last time a car whose components the game replaced was started over.
static REPLACED_AT: Mutex<Option<Instant>> = Mutex::new(None);
/// A height item went on or off: the next component replacement is an edit, not the echo of a set-up.
static REBIND_PENDING: AtomicBool = AtomicBool::new(false);

/// The handling asked for the player's car.
pub fn set(h: Handling) {
    let mut want = WANT.lock().unwrap_or_else(|e| e.into_inner());
    if want.0 != h {
        *want = (h, want.1 + 1);
    }
}

/// The player's car's own values, once read.
pub fn stock() -> Option<Stock> {
    *STOCK_SEEN.lock().unwrap_or_else(|e| e.into_inner())
}

/// Whether the player's car's values are loaded enough for the full tune menu.
pub fn ready() -> bool {
    READY.load(Ordering::Relaxed)
}

/// Whether the player's car has no components this mod can tune.
pub fn failed() -> bool {
    FAILED.load(Ordering::Relaxed)
}

/// The player is no longer in a vehicle: the next one has to be read before the full menu shows.
pub(super) fn leave() {
    READY.store(false, Ordering::Relaxed);
    super::forget_readable_pages();
}

/// The stance module changed a height item: the game will replace the handling components, and the
/// wheels have to be bound to the replacements (the next `tick` sees the replacement and does it).
pub(super) fn note_stance_change() {
    REBIND_PENDING.store(true, Ordering::Relaxed);
}

/// The current suspension raise of the car's first two axles, metres.
pub(super) fn current_raise(v: Entity) -> Option<[f32; 2]> {
    let ptr = vehicle_ptr(v)?;
    let (c, _) = comps(ptr);
    let s = c.suspension?;
    let axles: u64 = rd::<u64>(s + 0x08)?;
    let n: u16 = rd::<u16>(s + 0x10)?;
    if axles <= 0x10000 || n < 2 {
        return None;
    }
    Some([rd::<f32>(axles + 0x9c)?, rd::<f32>(axles + 0xf0 + 0x9c)?])
}

/// Keeps the published tyre radius in step with the wheel the game set up (a wheel rebuild replaces the
/// wheel objects; the gear chart follows it).
fn publish_tyre_radius(id: u32) {
    let Some(r) = wheel_comp(id).and_then(tyre_radius_of) else { return };
    let mut seen = STOCK_SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(st) = seen.as_mut()
        && (st.tyre_radius - r).abs() > 1e-4
    {
        st.tyre_radius = r;
    }
}

fn base() -> u64 {
    BASE.load(Ordering::Relaxed) as u64
}

fn rd<T: Copy>(at: u64) -> Option<T> {
    super::read(at)
}

fn wr(at: u64, v: f32) -> bool {
    if !readable(at, 4) {
        return false;
    }
    // SAFETY: a mapped address of a component of the player's car (its own copy, made below).
    unsafe { (at as *mut f32).write_unaligned(v) };
    true
}

fn wr_ptr(at: u64, v: u64) -> bool {
    if !readable(at, 8) {
        return false;
    }
    // SAFETY: a mapped pointer field of the car's own transmission object.
    unsafe { (at as *mut u64).write_unaligned(v) };
    true
}

fn call1(rva: usize, a: u64) -> Option<u64> {
    // SAFETY: a function of this build taking one argument, under the route's exception guard.
    unsafe { guarded(base() as usize + rva, a as usize, 0) }.ok()
}

/// The vehicle's object from its script handle (as GET_ENTITY_MODEL's handler does, under its lock), once a
/// tick: every module wants it, and each resolve enters the game's own lock.
pub(super) fn vehicle_ptr(v: Entity) -> Option<u64> {
    let tick = super::TICK.load(Ordering::Relaxed);
    {
        let cache = PTR.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((car, at, ptr)) = *cache
            && car == v
            && at == tick
        {
            return (ptr > 0x10000).then_some(ptr);
        }
    }
    let ptr = resolve(v).unwrap_or(0);
    *PTR.lock().unwrap_or_else(|e| e.into_inner()) = Some((v, tick, ptr));
    (ptr > 0x10000).then_some(ptr)
}

fn resolve(v: Entity) -> Option<u64> {
    let handle = Box::new(v.0);
    let lock = base() + NATIVE_LOCK as u64;
    call1(LOCK_ENTER, lock)?;
    let p = call1(RESOLVE_ENTITY, handle.as_ptr() as u64);
    let _ = call1(LOCK_LEAVE, lock);
    p.filter(|&p| p > 0x10000)
}

/// The wheel component of one entity id, looked up once a tick: it is one of the game's own calls, and
/// several modules want it.
pub(super) fn wheel_comp(id: u32) -> Option<u64> {
    let tick = super::TICK.load(Ordering::Relaxed);
    {
        let cache = WHEEL.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached, at, ptr)) = *cache
            && cached == id
            && at == tick
        {
            return (ptr > 0x10000).then_some(ptr);
        }
    }
    let ptr = call1(GET_WHEEL_COMP, u64::from(id)).filter(|&w| w > 0x10000).unwrap_or(0);
    *WHEEL.lock().unwrap_or_else(|e| e.into_inner()) = Some((id, tick, ptr));
    (ptr > 0x10000).then_some(ptr)
}

/// The caches above: (entity or entity id, tick, pointer).
static PTR: Mutex<Option<(Entity, u64, u64)>> = Mutex::new(None);
static WHEEL: Mutex<Option<(u32, u64, u64)>> = Mutex::new(None);

/// Checks the engine / transmission component accessors against their bytes for this build.
///
/// # Safety
/// The image of `size` bytes at `base` is mapped.
pub(super) unsafe fn check_live(base: usize, size: usize) {
    let ok = |rva: usize| -> bool {
        if rva + ACCESSOR_HEAD.len() > size {
            return false;
        }
        // SAFETY: inside the mapped image (checked above).
        let head = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, ACCESSOR_HEAD.len()) };
        head == ACCESSOR_HEAD
    };
    ENGINE_OK.store(ok(ENGINE_COMPONENT), Ordering::Relaxed);
    GEARBOX_OK.store(ok(GEARBOX_COMPONENT), Ordering::Relaxed);
    tracing::info!(
        engine = ENGINE_OK.load(Ordering::Relaxed),
        gearbox = GEARBOX_OK.load(Ordering::Relaxed),
        "horizon: live telemetry accessors checked"
    );
}

/// The player's car's live engine and gearbox readings, for the speedometer.
pub(super) struct Live {
    pub rpm: f32,
    pub redline: f32,
    /// -1 reverse, 0 unknown/neutral, 1.. forward gear.
    pub gear: i32,
}

/// Reads the player's car's live telemetry (the engine's runtime object through its accessor, the
/// transmission's gear through its own).
pub(super) fn live(v: Entity) -> Option<Live> {
    #[cfg(feature = "debug")]
    let at = std::time::Instant::now();
    let out = live_impl(v);
    #[cfg(feature = "debug")]
    {
        let total = at.elapsed().as_micros() as u64;
        if total >= 5_000 {
            tracing::info!(total_ms = total as f64 / 1000.0, ok = out.is_some(), "horizon handling: slow live read");
        }
    }
    out
}

fn live_impl(v: Entity) -> Option<Live> {
    let ptr = vehicle_ptr(v)?;
    let id: u32 = rd::<u32>(ptr + 0x9c)?;
    let engine = engine_runtime(id)?;
    let rpm = rd::<f32>(engine + 0x34)? * RPM_PER_RAD_S;
    let redline = rd::<f32>(engine + 0x70)? * RPM_PER_RAD_S;
    if !rpm.is_finite()
        || !(0.0..=40000.0).contains(&rpm)
        || !redline.is_finite()
        || !(1000.0..=25000.0).contains(&redline)
    {
        return None;
    }
    let gear = match gearbox_object(id, ptr) {
        Some(t) => {
            let count: i32 = rd::<i32>(t + 0xd4).unwrap_or(0);
            let first: i32 = rd::<i32>(t + 0xe8).unwrap_or(0);
            let reverse: i32 = rd::<i32>(t + 0xe4).unwrap_or(-1);
            let current: i32 = rd::<i32>(t + 0xc4).unwrap_or(-1);
            if count < 1
                || count > 16
                || first < 0
                || first >= count
                || reverse < -1
                || reverse >= first
                || current < 0
                || current >= count
            {
                0
            } else if current == reverse {
                -1
            } else {
                current - first + 1
            }
        }
        None => 0,
    };
    Some(Live { rpm, redline, gear })
}

/// The engine's redline, RPM (0 when the engine was not readable).
fn redline_of(id: u32) -> f32 {
    engine_runtime(id)
        .and_then(|e| rd::<f32>(e + 0x70))
        .map(|r| r * RPM_PER_RAD_S)
        .filter(|r| r.is_finite() && (1000.0..=25000.0).contains(r))
        .unwrap_or(0.0)
}

fn engine_runtime(id: u32) -> Option<u64> {
    if !ENGINE_OK.load(Ordering::Relaxed) {
        return None;
    }
    let comp = call1(ENGINE_COMPONENT, u64::from(id)).filter(|&c| c > 0x10000)?;
    let engine = rd::<u64>(comp + 0xf0)?;
    (engine > 0x10000).then_some(engine)
}

/// The player's transmission object: through the gearbox accessor when it is where this build has it,
/// else the one the gearbox update's hook last saw (when that one is this car's).
fn gearbox_object(id: u32, veh: u64) -> Option<u64> {
    if GEARBOX_OK.load(Ordering::Relaxed)
        && let Some(t) = call1(GEARBOX_COMPONENT, u64::from(id))
            .map(|c| c + 0x10)
            .filter(|&t| t > 0x10000)
        && rd::<u64>(t) == Some(veh)
    {
        return Some(t);
    }
    let gb = GEARBOX_SEEN.load(Ordering::Relaxed);
    (gb > 0x10000 && rd::<u64>(gb) == Some(veh)).then_some(gb)
}

/// The car's component table: (pointer array, group count, groups).
fn table(veh: u64) -> Option<(u64, u32, u64)> {
    let mut pg = Pages::new();
    let id: u32 = pg.rd(veh + 0x9c)?;
    let wc = wheel_comp(id)?;
    let w0p: u64 = pg.rd(wc + 0x98)?;
    let w0: u64 = pg.rd(w0p)?;
    let c: u64 = pg.rd(w0 + 0x1168)?;
    let arr: u64 = pg.rd(c + 0x18)?;
    let groups: u32 = pg.rd(c + 0x20)?;
    let gp: u64 = pg.rd(c + 0x28)?;
    (arr > 0x10000 && gp > 0x10000 && groups > 0 && groups <= 64).then_some((arr, groups, gp))
}

/// Every slot of the table: (the array slot's address, the component).
fn slots(veh: u64) -> Vec<(u64, u64)> {
    let Some((arr, groups, gp)) = table(veh) else { return Vec::new() };
    let mut pg = Pages::new();
    let mut out = Vec::new();
    for g in 0..u64::from(groups) {
        let group = gp + g * 0x90;
        for i in 0..16u64 {
            let Some(ctrl) = pg.rd::<u8>(group + i) else { continue };
            if ctrl & 0x80 != 0 {
                continue;
            }
            let Some(index) = pg.rd::<u32>(group + 16 + i * 8 + 4) else { continue };
            let at = arr + u64::from(index) * 8;
            if let Some(comp) = pg.rd::<u64>(at).filter(|&c| c > 0x10000) {
                out.push((at, comp));
            }
        }
    }
    out
}

fn kind(comp: u64) -> Option<usize> {
    let vt: u64 = rd(comp)?;
    let rva = vt.checked_sub(base())? as usize;
    [VT_CHASSIS, VT_WHEELS, VT_SUSPENSION, VT_DOWNFORCE, VT_DRIVETRAIN].iter().position(|&k| k == rva)
}

/// The slots of the components the tune is written into, with the component each holds: the ones to look at
/// again to know whether the car still carries the tune.
fn watch(slots: &[(u64, u64)]) -> Vec<(u64, u64)> {
    slots.iter().copied().filter(|&(_, comp)| kind(comp).is_some()).collect()
}

fn comps(veh: u64) -> (Comps, Vec<(u64, u64)>) {
    let slots = slots(veh);
    let mut c = Comps { chassis: None, wheels: None, suspension: None, downforce: None, drivetrain: None, engine: None };
    for &(_, comp) in &slots {
        if rd::<u64>(comp).and_then(|vt| vt.checked_sub(base())) == Some(VT_ENGINE as u64) {
            c.engine = Some(comp);
            continue;
        }
        match kind(comp) {
            Some(0) => c.chassis = Some(comp),
            Some(1) => c.wheels = Some(comp),
            Some(2) => c.suspension = Some(comp),
            Some(3) => c.downforce = Some(comp),
            Some(4) => c.drivetrain = Some(comp),
            _ => {}
        }
    }
    (c, slots)
}

/// The engine's peak torque (N·m, +0x20) and torque curve from its EngineHandlingData component: the
/// curve object at +0x10 holds an array (+0x20) of u16 count (+0x28) entries, 0x14 bytes each: rpm at
/// +0x0, share of peak torque at +0x4. Empty when the data does not look right.
fn read_engine(pg: &mut Pages, eng: u64) -> (f32, Vec<(f32, f32)>) {
    let peak = pg
        .rd::<f32>(eng + 0x20)
        .filter(|v| v.is_finite() && *v > 0.0 && *v < 100_000.0)
        .unwrap_or(0.0);
    let mut curve = Vec::new();
    if peak > 0.0
        && let Some(cv) = pg.rd::<u64>(eng + 0x10).filter(|&p| p > 0x10000)
        && let Some(arr) = pg.rd::<u64>(cv + 0x20).filter(|&p| p > 0x10000)
        && let Some(n) = pg.rd::<u16>(cv + 0x28).filter(|&n| (2..=64).contains(&n))
    {
        for i in 0..u64::from(n) {
            let at = arr + i * 0x14;
            let (Some(rpm), Some(share)) = (pg.rd::<f32>(at), pg.rd::<f32>(at + 4)) else {
                curve.clear();
                break;
            };
            let ordered = curve.last().is_none_or(|&(last, _)| rpm > last);
            if !rpm.is_finite()
                || !share.is_finite()
                || !(0.0..=30_000.0).contains(&rpm)
                || !(0.0..=20.0).contains(&share)
                || !ordered
            {
                curve.clear();
                break;
            }
            curve.push((rpm, share));
        }
    }
    if curve.len() < 2 {
        curve.clear();
    }
    (peak, curve)
}

/// `n` floats from `at`, for the probe's log lines.
#[cfg(feature = "debug")]
fn floats(at: u64, n: usize) -> String {
    let mut s = String::new();
    for i in 0..n {
        let Some(v) = rd::<f32>(at + i as u64 * 4) else { break };
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{v:.4}"));
    }
    s
}

/// The gearbox update's hook: notes the transmission object, then runs the displaced head and the rest of
/// the update through the trampoline. It changes nothing (read-only evidence, first).
///
/// # Safety
/// Runs in the game's physics path; the trampoline is ours and the object is only read.
unsafe extern "system" fn gearbox_hook(gb: u64, a: f32, b: f32, c: f32) {
    GEARBOX_SEEN.store(gb, Ordering::Relaxed);
    let trampoline = GEARBOX_TRAMPOLINE.load(Ordering::Relaxed);
    if trampoline == 0 {
        return;
    }
    // SAFETY: the update takes (object, f32, f32, f32) and the trampoline is its displaced head.
    let rest = unsafe { std::mem::transmute::<usize, extern "system" fn(u64, f32, f32, f32)>(trampoline) };
    rest(gb, a, b, c);
}

/// A 64 KB page of ours inside a ±2 GB reach of `near`, or null: a `jmp rel32` from the image can only
/// reach that far, and this mod is mapped far away (the first attempt with a plain rel32 from our own code
/// was out of reach, 2026-12-19).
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

/// Hooks the gearbox update when the image is the build these offsets are for and its head is unchanged.
///
/// # Safety
/// The image of `size` bytes at `base` stays mapped and nothing of it runs yet.
pub(super) unsafe fn install_gearbox_hook(base: usize, size: usize) {
    if GEARBOX_UPDATE + 0x20 > size {
        tracing::warn!("horizon probe: the gearbox update is outside the image; not hooked");
        return;
    }
    let at = base + GEARBOX_UPDATE;
    // SAFETY: inside the mapped image (checked above).
    let head = unsafe { std::slice::from_raw_parts(at as *const u8, GEARBOX_HEAD.len()) };
    if head != GEARBOX_HEAD {
        tracing::warn!(head = %head.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" "), "horizon probe: the gearbox update is not as 1.0.2.1 has it; not hooked");
        return;
    }
    // SAFETY: a fresh page of our own for the trampoline.
    let trampoline = unsafe {
        VirtualAlloc(std::ptr::null(), 64, MEM_COMMIT | MEM_RESERVE, PAGE_EXECUTE_READWRITE)
    }
    .cast::<u8>();
    if trampoline.is_null() {
        tracing::warn!("horizon probe: no memory for the gearbox hook");
        return;
    }
    // SAFETY: our page: the displaced head, then a jump back to just after it.
    unsafe {
        std::ptr::copy_nonoverlapping(head.as_ptr(), trampoline, head.len());
        let mut back = [0xffu8, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        back[6..].copy_from_slice(&((at + head.len()) as u64).to_le_bytes());
        std::ptr::copy_nonoverlapping(back.as_ptr(), trampoline.add(head.len()), back.len());
    }
    GEARBOX_TRAMPOLINE.store(trampoline as usize, Ordering::Relaxed);
    // A stub near the image that jumps to us by absolute address: our own code is too far for a rel32.
    let stub = page_near(at);
    if stub.is_null() {
        tracing::warn!("horizon probe: no page near the image for the gearbox hook; not hooked");
        return;
    }
    // SAFETY: our page (allocated above): `jmp qword ptr [rip+0]` then the address.
    unsafe {
        let mut jump = [0xffu8, 0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        jump[6..].copy_from_slice(&(gearbox_hook as unsafe extern "system" fn(u64, f32, f32, f32) as usize as u64).to_le_bytes());
        std::ptr::copy_nonoverlapping(jump.as_ptr(), stub, jump.len());
    }
    let mut patch = [0x90u8; 6];
    patch[0] = 0xe9;
    let rel = stub as i64 - (at + 5) as i64;
    let Ok(rel) = i32::try_from(rel) else {
        tracing::warn!("horizon probe: the gearbox stub is out of reach; not hooked");
        return;
    };
    patch[1..5].copy_from_slice(&rel.to_le_bytes());
    let mut old = 0;
    // SAFETY: the update's head (checked above), made writable for the write and put back.
    unsafe {
        if VirtualProtect(at as *const _, patch.len(), PAGE_EXECUTE_READWRITE, &mut old) == 0 {
            tracing::warn!("horizon probe: the gearbox update would not become writable; not hooked");
            return;
        }
        std::ptr::copy_nonoverlapping(patch.as_ptr(), at as *mut u8, patch.len());
        VirtualProtect(at as *const _, patch.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const _, patch.len());
    }
    tracing::info!(stub = format!("{:#x}", stub as usize), "horizon probe: the gearbox update is hooked (read-only: the transmission object is only noted)");
}

/// The probe's log lines (`HORIZON_PROBE=1`): static-analysis evidence, not the mod's own work, and each
/// pass of it reads the car's whole slot table.
#[cfg(feature = "debug")]
fn probing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("HORIZON_PROBE").is_ok_and(|v| !v.is_empty() && v.trim() != "0"))
}

/// What the transmission object holds, once per car, against the car's own drivetrain component.
#[cfg(feature = "debug")]
fn probe_gearbox(veh: u64) {
    if !probing() {
        return;
    }
    let gb = GEARBOX_SEEN.load(Ordering::Relaxed);
    if gb <= 0x10000 || GEARBOX_LOGGED.load(Ordering::Relaxed) == gb {
        return;
    }
    let owner = rd::<u64>(gb).unwrap_or(0);
    if owner != veh {
        return;
    }
    GEARBOX_LOGGED.store(gb, Ordering::Relaxed);
    let settings = rd::<u64>(gb + 0x08).unwrap_or(0);
    let drivetrain = slots(veh)
        .into_iter()
        .filter(|&(_, c)| rd::<u64>(c).and_then(|vt| vt.checked_sub(base())).is_some_and(|r| r as usize == VT_DRIVETRAIN))
        .map(|(_, c)| c)
        .next()
        .unwrap_or(0);
    let table = |off: u64, first: usize| -> String {
        let Some(p) = rd::<u64>(gb + off).filter(|&p| p > 0x10000) else { return format!("{off:#x}:none") };
        format!("{off:#x}:{p:#x} {}", floats(p, first))
    };
    tracing::info!(
        gearbox = format!("{gb:#x}"),
        settings = format!("{settings:#x}"),
        drivetrain = format!("{drivetrain:#x}"),
        settings_is_drivetrain = settings == drivetrain,
        ratios = %table(0x28, 10),
        down = %table(0x38, 10),
        up = %table(0x48, 10),
        gears = rd::<u32>(gb + 0xd4).unwrap_or(0),
        gear = rd::<u32>(gb + 0xc4).unwrap_or(0),
        target = rd::<u32>(gb + 0xcc).unwrap_or(0),
        state = %floats(gb + 0xa0, 0x0c),
        "horizon probe: gearbox"
    );
}

/// Reads the car's gearbox tables once the hook has seen its transmission object: the ratios at `+0x28`
/// (eight entries: 0 the reverse gear, the forward gears after it, `+0xd4` the count). Kept as they were,
/// so every edit is a multiplier of the car's own.
fn learn_gearbox(car: &mut Car) -> bool {
    let gb = GEARBOX_SEEN.load(Ordering::Relaxed);
    if gb <= 0x10000 || rd::<u64>(gb).unwrap_or(0) != car.ptr {
        return false;
    }
    // The same object as last read: nothing new. A different one owned by the car (the game rebuilt the
    // transmission) is read again, or the tune would be written through its stale tables.
    if car.own.gearbox == gb {
        return false;
    }
    let gears = rd::<u32>(gb + 0xd4).unwrap_or(0).clamp(1, 8);
    car.own.gears = gears;
    car.own.gearbox = gb;
    let Some(ratios) = rd::<u64>(gb + 0x28).filter(|&p| p > 0x10000) else { return false };
    car.own.ratios = (0..u64::from(gears)).map(|i| rd::<f32>(ratios + i * 4).unwrap_or(0.0)).collect();
    remember_gearbox_stock(car.ptr, car.id, &car.own);
    let (count, stock_ratios) = gear_stock(&car.own);
    if let Some(st) = STOCK_SEEN.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        st.gears = count;
        st.ratios = stock_ratios;
    }
    tracing::info!(gearbox = format!("{gb:#x}"), gears, "horizon handling: the car's gearbox tables read");
    true
}

/// The forward gears' stock values: their count and their ratios.
fn gear_stock(own: &Own) -> (u32, [f32; 8]) {
    let mut ratios = [0.0f32; 8];
    // The tables' entry 0 is the reverse gear, the forward gears after it.
    let forward = own.ratios.len().saturating_sub(1).min(8);
    for i in 0..forward {
        ratios[i] = own.ratios[i + 1];
    }
    (forward as u32, ratios)
}

/// Writes the asked gear ratios over the car's own (the forward gears only: the reverse gear, index 0, is
/// left as it is). The final drive is the multiplier over every forward gear.
fn write_gearbox(veh: u64, own: &Own, h: &Handling, was: Option<Handling>, force: bool) {
    let was = was.unwrap_or(STOCK);
    // Nothing asked for here that was not already in: a slider of another block writes nothing at all.
    if own.gearbox == 0 || (!force && h.ratios == was.ratios && h.final_drive == was.final_drive) {
        return;
    }
    // The transmission object must still be this car's: the tables it points at could be freed ones.
    if rd::<u64>(own.gearbox) != Some(veh) {
        return;
    }
    let Some(ratios) = rd::<u64>(own.gearbox + 0x28).filter(|&p| p > 0x10000) else { return };
    let forward = own.ratios.len().saturating_sub(1).min(8);
    for i in 0..forward {
        let table = i + 1;
        wr(ratios + table as u64 * 4, own.ratios[table] * h.final_drive * h.ratios[i]);
    }
}

/// Whether a component is a heap copy (a car's own): the game's heap header before it holds the low half
/// of its own address.
fn is_own(comp: u64) -> bool {
    rd::<u32>(comp - 0x10).is_some_and(|h| h == (comp - 0x10) as u32)
}

/// Makes the component at array slot `at` the car's own (cloned, the slot pointed at the copy); its address.
fn make_own(at: u64, comp: u64, owned: &mut Vec<u64>) -> Option<u64> {
    if owned.contains(&comp) || is_own(comp) {
        return Some(comp);
    }
    let vt: u64 = rd(comp)?;
    let clone: u64 = rd(vt + 0x18)?;
    let rva = clone.checked_sub(base())? as usize;
    let copy = call1(rva, comp).filter(|&c| c > 0x10000 && kind(c) == kind(comp))?;
    // SAFETY: the car's component array slot (read above), pointed at the game-made copy.
    unsafe { (at as *mut u64).write_unaligned(copy) };
    owned.push(copy);
    Some(copy)
}

/// The front wheel's tyre radius, rim radius and the front / rear tyre widths (metres) through a page-checked
/// pass: the wheel component's array at +0x98; each wheel's bone +0x11a0, tyre radius +0x1290, rim radius
/// +0x1294 and tyre width +0x1298 (some builds hold the width in millimetres: values above 10 are taken as
/// such).
fn wheel_sizes(pg: &mut Pages, wc: u64) -> (f32, f32, f32, f32) {
    let Some(n) = pg.rd::<i32>(wc + 0x94) else { return (0.0, 0.0, 0.0, 0.0) };
    let Some(arr) = pg.rd::<u64>(wc + 0x98) else { return (0.0, 0.0, 0.0, 0.0) };
    if !(1..=10).contains(&n) || arr < 0x10000 {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let (mut radius, mut rim, mut front, mut rear, mut first, mut last) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for i in 0..n as u64 {
        let Some(wheel) = pg.rd::<u64>(arr + i * 8).filter(|&w| w > 0x10000) else { continue };
        let bone = pg.rd::<i16>(wheel + 0x11a0).unwrap_or(0);
        let r = pg.rd::<f32>(wheel + 0x1290).unwrap_or(0.0);
        let rr = pg.rd::<f32>(wheel + 0x1294).unwrap_or(0.0);
        let mut w = pg.rd::<f32>(wheel + 0x1298).unwrap_or(0.0);
        if w > 10.0 {
            w /= 1000.0;
        }
        if radius <= 0.0 && r.is_finite() && (0.05..=2.0).contains(&r) {
            radius = r;
        }
        if rim <= 0.0 && rr.is_finite() && (0.02..=2.5).contains(&rr) {
            rim = rr;
        }
        if w.is_finite() && (0.05..=2.0).contains(&w) {
            if first <= 0.0 {
                first = w;
            }
            last = w;
            if matches!(bone, 0x1e | 0x1f) && front <= 0.0 {
                front = w;
            } else if matches!(bone, 0x20 | 0x21) && rear <= 0.0 {
                rear = w;
            }
        }
    }
    if front <= 0.0 {
        front = first;
    }
    if rear <= 0.0 {
        rear = last;
    }
    (radius, rim, front, rear)
}

/// The same radius, for the periodic refresh after a wheel rebuild.
fn tyre_radius_of(wc: u64) -> Option<f32> {
    let n = rd::<i32>(wc + 0x94)?;
    let arr = rd::<u64>(wc + 0x98)?;
    if !(1..=10).contains(&n) || arr < 0x10000 {
        return None;
    }
    let wheel = rd::<u64>(arr)?;
    if wheel < 0x10000 {
        return None;
    }
    let r = rd::<f32>(wheel + 0x1290)?;
    (r.is_finite() && (0.05..=2.0).contains(&r)).then_some(r)
}

/// The drivetrain component's own gear ratios (`fGearRatios`, +0xb8: an `atArray` of floats, reverse
/// first). The transmission object the gearbox hook learns carries the same table and the up-shift
/// speeds; this one is already there when the car is entered, so the gear rows can show at once.
fn drivetrain_ratios(dt: u64, pg: &mut Pages) -> Option<(Vec<f32>, u32)> {
    let data: u64 = pg.rd(dt + 0xb8)?;
    let n: u16 = pg.rd(dt + 0xc0)?;
    if data <= 0x10000 || n == 0 || n > 8 {
        return None;
    }
    let mut ratios = Vec::with_capacity(n as usize);
    let mut any = false;
    for i in 0..u64::from(n) {
        let r = pg.rd::<f32>(data + i * 4)?;
        if !r.is_finite() || r.abs() > 20.0 {
            return None;
        }
        any |= r.abs() > 1e-6;
        ratios.push(r);
    }
    any.then_some((ratios, u32::from(n)))
}

fn read_own(c: &Comps, id: u32) -> Option<Own> {
    let w = c.wheels?;
    let mut pg = Pages::new();
    let mass = c.chassis.and_then(|ch| pg.rd::<f32>(ch + 0x08)).unwrap_or(0.0);
    let drag = c.chassis.and_then(|ch| pg.rd::<f32>(ch + 0x0c)).unwrap_or(0.0);
    let downforce = [
        c.downforce.and_then(|d| pg.rd::<f32>(d + 0x08)).unwrap_or(0.0),
        c.downforce.and_then(|d| pg.rd::<f32>(d + 0x0c)).unwrap_or(0.0),
    ];
    let final_drive = c
        .drivetrain
        .and_then(|d| pg.rd::<f32>(d + 0x18))
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0);
    let (tyre_radius, rim_radius, tyre_width_front, tyre_width_rear) =
        wheel_comp(id).map_or((0.0, 0.0, 0.0, 0.0), |wc| wheel_sizes(&mut pg, wc));
    let com = [
        c.chassis.and_then(|ch| pg.rd::<f32>(ch + 0x24)).unwrap_or(0.0),
        c.chassis.and_then(|ch| pg.rd::<f32>(ch + 0x28)).unwrap_or(0.0),
    ];
    let inertia = [
        c.chassis.and_then(|ch| pg.rd::<f32>(ch + 0x30)).unwrap_or(0.0),
        c.chassis.and_then(|ch| pg.rd::<f32>(ch + 0x34)).unwrap_or(0.0),
        c.chassis.and_then(|ch| pg.rd::<f32>(ch + 0x38)).unwrap_or(0.0),
    ];
    let (shift_up_delay, shift_down_delay) = c
        .drivetrain
        .map(|d| (pg.rd::<f32>(d + 0x84).unwrap_or(0.0), pg.rd::<f32>(d + 0x88).unwrap_or(0.0)))
        .unwrap_or((0.0, 0.0));
    let shift_point = c
        .drivetrain
        .and_then(|d| pg.rd::<f32>(d + UPSHIFT_FIELD))
        .filter(|v| v.is_finite() && *v > 0.05 && *v < 3.0)
        .unwrap_or(0.0);
    let redline = redline_of(id);
    let (peak_torque, torque_curve) = c.engine.map_or((0.0, Vec::new()), |e| read_engine(&mut pg, e));
    let mut own = Own {
        mass,
        steer: pg.rd(w + 0x08)?,
        drive_bias: pg.rd(w + 0x60)?,
        awd: [
            pg.rd(w + 0x64)?,
            pg.rd(w + 0x68)?,
            pg.rd(w + 0x70)?,
            pg.rd(w + 0x74)?,
            pg.rd(w + 0x78)?,
            pg.rd(w + 0x114)?,
        ],
        drive_grip: [pg.rd(w + 0x88)?, pg.rd(w + 0x8c)?],
        brake: pg.rd(w + 0xb4)?,
        brake_bias: pg.rd(w + 0xb8)?,
        handbrake: pg.rd(w + 0xcc)?,
        downforce,
        drag,
        final_drive,
        tyre_radius,
        rim_radius,
        tyre_width_front,
        tyre_width_rear,
        traction_bias: pg.rd(w + 0x100).unwrap_or(0.0),
        low_speed_traction_loss: pg.rd(w + 0x108).unwrap_or(0.0),
        abs_bias: pg.rd(w + 0xdc).unwrap_or(0.0),
        com,
        inertia,
        shift_up_delay,
        shift_down_delay,
        redline,
        peak_torque,
        torque_curve,
        shift_point,
        ..Own::default()
    };
    // The gear ratios are in the drivetrain component too: read them now, before the car is driven.
    if let Some(dt) = c.drivetrain
        && let Some((ratios, gears)) = drivetrain_ratios(dt, &mut pg)
    {
        own.ratios = ratios;
        own.gears = gears;
    }
    let tyres: u64 = pg.rd(w + 0x1f8)?;
    let n: u16 = pg.rd(w + 0x200)?;
    if tyres > 0x10000 && n <= 8 {
        for i in 0..u64::from(n) {
            let e = tyres + i * 0x34;
            own.tyres.push((pg.rd(e + 0x24)?, pg.rd(e + 0x28)?));
        }
    }
    if let Some(s) = c.suspension {
        let axles: u64 = pg.rd(s + 0x08)?;
        let n: u16 = pg.rd(s + 0x10)?;
        if axles > 0x10000 && n <= 8 {
            for i in 0..u64::from(n) {
                let a = axles + i * 0xf0;
                own.axles.push([pg.rd(a + 0x08)?, pg.rd(a + 0x0c)?, pg.rd(a + 0x8c)?, pg.rd(a + 0x90)?, pg.rd(a + 0x9c)?, pg.rd(a + 0xb4)?, pg.rd(a + 0xb8)?]);
            }
        }
    }
    Some(own)
}

/// Writes `h` over the car's own values into its (own) components, a block at a time: a block whose values
/// did not move since the last apply is left alone, so a held slider writes only what it steps.
fn write(c: &Comps, own: &Own, h: &Handling, was: Option<Handling>, force: bool) {
    let was = was.unwrap_or(STOCK);
    let chassis = force
        || h.mass != was.mass
        || h.drag != was.drag
        || h.com_long != was.com_long
        || h.com_height != was.com_height
        || h.inertia != was.inertia;
    let wheels = force
        || h.steer != was.steer
        || h.brake != was.brake
        || h.brake_bias != was.brake_bias
        || h.handbrake != was.handbrake
        || h.drive_bias != was.drive_bias
        || h.front_drive != was.front_drive
        || h.drive_grip_front != was.drive_grip_front
        || h.drive_grip_rear != was.drive_grip_rear
        || h.grip_front != was.grip_front
        || h.grip_rear != was.grip_rear
        || h.traction_bias != was.traction_bias
        || h.low_speed_traction_loss != was.low_speed_traction_loss
        || h.abs_bias != was.abs_bias;
    let suspension = force
        || h.bump_front != was.bump_front
        || h.bump_rear != was.bump_rear
        || h.rebound_front != was.rebound_front
        || h.rebound_rear != was.rebound_rear
        || h.spring_a_front != was.spring_a_front
        || h.spring_a_rear != was.spring_a_rear
        || h.spring_b_front != was.spring_b_front
        || h.spring_b_rear != was.spring_b_rear
        || h.travel_up_front != was.travel_up_front
        || h.travel_up_rear != was.travel_up_rear
        || h.travel_down_front != was.travel_down_front
        || h.travel_down_rear != was.travel_down_rear;
    let downforce = force || h.downforce_front != was.downforce_front || h.downforce_rear != was.downforce_rear;
    let drivetrain = force
        || h.shift_up_delay != was.shift_up_delay
        || h.shift_down_delay != was.shift_down_delay
        || h.shift_point != was.shift_point;
    if let Some(ch) = c.chassis
        && chassis
    {
        if own.mass > 0.0 {
            wr(ch + 0x08, own.mass * h.mass);
        }
        // The air drag the chassis was built with.
        if own.drag > 0.0 {
            wr(ch + 0x0c, own.drag * h.drag);
        }
        // Centre of mass: longitudinal offset (+0x24) and height (+0x28), metres; the lateral is 0.
        if force || own.com[0] != 0.0 || own.com[1] != 0.0 || h.com_long.is_some() || h.com_height.is_some() {
            wr(ch + 0x24, h.com_long.map_or(own.com[0], |v| v / 100.0));
            wr(ch + 0x28, h.com_height.map_or(own.com[1], |v| v / 100.0));
        }
        // Inertia multipliers (+0x30, +0x34, +0x38).
        if force || own.inertia.iter().any(|&v| v != 0.0) || h.inertia.iter().any(Option::is_some) {
            for (i, at) in [0x30u64, 0x34, 0x38].into_iter().enumerate() {
                wr(ch + at, h.inertia[i].unwrap_or(own.inertia[i]));
            }
        }
    }
    if let Some(w) = c.wheels
        && wheels
    {
        let lock = (own.steer * h.steer).clamp(0.1, 1.4);
        wr(w + 0x08, lock);
        wr(w + 0x0c, 1.0 / lock);
        if own.drive_bias >= 0.0 {
            // The bias, and the front / rear shares the game derives from it at load (0: RWD 0/1; up to
            // 0.99: 2b / 2-2b; else FWD 1/0).
            let b = h.drive_bias.unwrap_or(own.drive_bias).clamp(0.0, 1.0);
            let (front, rear) = if b < 0.01 { (0.0, 1.0) } else if b <= 0.99 { (2.0 * b, 2.0 - 2.0 * b) } else { (1.0, 0.0) };
            wr(w + 0x60, b);
            wr(w + 0x64, front);
            wr(w + 0x68, rear);
            // Sharing the drive is not enough on a car built for one axle: the front axle's own drive setup
            // (+0x70, +0x74, +0x78, +0x114) is all zeros there, and the front wheels take next to no torque
            // however the shares are set. While the split is off the car's own, an AWD car's setup is put in
            // (0.7 / 0.7 / 1.0 / 0.5, 2026-12-20 dump); back at the car's own, its own values return.
            let auto = if b > 0.01 && b < 0.99 && own.awd[2] <= 0.0 {
                [0.7, 0.7, 1.0, 0.5]
            } else {
                [own.awd[2], own.awd[3], own.awd[4], own.awd[5]]
            };
            for (i, at) in [0x70u64, 0x74, 0x78, 0x114].into_iter().enumerate() {
                wr(w + at, h.front_drive[i].unwrap_or(auto[i]));
            }
        }
        // The drive grip the car was set up with, an axle each (0: the front axle).
        if own.drive_grip[0] > 0.0 {
            wr(w + 0x88, own.drive_grip[0] * h.drive_grip_front);
        }
        if own.drive_grip[1] > 0.0 {
            wr(w + 0x8c, own.drive_grip[1] * h.drive_grip_rear);
        }
        wr(w + 0xb4, own.brake * h.brake);
        wr(w + 0xb8, h.brake_bias.unwrap_or(own.brake_bias).clamp(0.0, 1.0));
        wr(w + 0xcc, own.handbrake * h.handbrake);
        // Front traction share (+0x100), low-speed traction loss (+0x108), ABS front share (+0xdc).
        if force || own.traction_bias > 0.0 || h.traction_bias.is_some() {
            wr(w + 0x100, h.traction_bias.unwrap_or(own.traction_bias).clamp(0.0, 1.0));
        }
        if force || own.low_speed_traction_loss > 0.0 || h.low_speed_traction_loss.is_some() {
            wr(w + 0x108, h.low_speed_traction_loss.unwrap_or(own.low_speed_traction_loss).clamp(0.0, 5.0));
        }
        if force || own.abs_bias > 0.0 || h.abs_bias.is_some() {
            wr(w + 0xdc, h.abs_bias.unwrap_or(own.abs_bias).clamp(0.0, 1.0));
        }
        if let Some(tyres) = rd::<u64>(w + 0x1f8).filter(|&t| t > 0x10000) {
            for (i, (peak, sliding)) in own.tyres.iter().enumerate() {
                // One table entry an axle, the front first: each takes its own multiplier.
                let axle = if i == 0 { h.grip_front } else { h.grip_rear };
                let k = axle;
                let e = tyres + i as u64 * 0x34;
                wr(e + 0x24, peak * k);
                wr(e + 0x28, sliding * k);
            }
        }
    }
    if suspension
        && let Some(s) = c.suspension
        && let Some(axles) = rd::<u64>(s + 0x08).filter(|&a| a > 0x10000)
    {
        for (i, a) in own.axles.iter().enumerate() {
            let at = axles + i as u64 * 0xf0;
            // The first axle is the front one; the rest take the rear's numbers. Bump (+0x08) and rebound
            // (+0x0c) damping are separate channels, each with its own per-axle multiplier.
            let (bump, rebound, spring_a, spring_b) = if i == 0 {
                (h.bump_front, h.rebound_front, h.spring_a_front, h.spring_b_front)
            } else {
                (h.bump_rear, h.rebound_rear, h.spring_a_rear, h.spring_b_rear)
            };
            wr(at + 0x08, a[0] * bump);
            wr(at + 0x0c, a[1] * rebound);
            // +0xb4 and +0xb8 are the two vertical spring terms the force solver (0x1e9d80) reads.
            wr(at + 0xb4, a[5] * spring_a);
            wr(at + 0xb8, a[6] * spring_b);
            // Suspension travel limits: upper (+0x8c) and lower (+0x90), metres.
            let (up, down) = if i == 0 {
                (h.travel_up_front, h.travel_down_front)
            } else {
                (h.travel_up_rear, h.travel_down_rear)
            };
            wr(at + 0x8c, up.map_or(a[2], |v| v / 100.0));
            wr(at + 0x90, down.map_or(a[3], |v| v / 100.0));
        }
    }
    if let Some(dt) = c.drivetrain
        && drivetrain
    {
        // Upshift (+0x84) and downshift (+0x88) delay, seconds.
        if force || own.shift_up_delay > 0.0 || h.shift_up_delay.is_some() {
            wr(dt + 0x84, h.shift_up_delay.map_or(own.shift_up_delay, |v| v / 1000.0));
        }
        if force || own.shift_down_delay > 0.0 || h.shift_down_delay.is_some() {
            wr(dt + 0x88, h.shift_down_delay.map_or(own.shift_down_delay, |v| v / 1000.0));
        }
        // Up-shift point (+0x5c): the share of the redline the gearbox shifts up at. The car's own
        // share is kept and put back at stock; an asked RPM is turned into a share with the redline.
        if h.shift_point.is_some() || (own.shift_point > 0.0 && (force || h.shift_point != was.shift_point)) {
            let share = match h.shift_point {
                Some(rpm) => {
                    let redline = if own.redline > 1000.0 { own.redline } else { 7000.0 };
                    (rpm / redline).clamp(SHIFT_POINT_MIN_FACTOR, SHIFT_POINT_MAX_FACTOR)
                }
                None => own.shift_point,
            };
            wr(dt + UPSHIFT_FIELD, share);
        }
    }
    if let Some(d) = c.downforce
        && downforce
    {
        // The two coefficients the car's own downforce block starts with, the front one first. (Which of
        // them the game weights how is not known yet: the probe logs the whole block each car.)
        if own.downforce[0] > 0.0 {
            wr(d + 0x08, own.downforce[0] * h.downforce_front);
        }
        if own.downforce[1] > 0.0 {
            wr(d + 0x0c, own.downforce[1] * h.downforce_rear);
        }
    }
}

/// Sets the car's wheels up again from its (now own) components: the wheels and axles cache pointers to
/// the components they were set up from (wheel +0x1170 the wheels component, +0x1178 its tyre entry, axle
/// +0x08 its suspension entry), so a change only reaches them this way (`~/modref/handling-re/live/LIVE.md`).
fn resetup(veh: u64) {
    let Some(id) = rd::<u32>(veh + 0x9c) else { return };
    let Some(wc) = call1(GET_WHEEL_COMP, u64::from(id)).filter(|&w| w > 0x10000) else { return };
    // The container's flag first: a later rebuild by the game then sets the wheels up again too (without it
    // they would keep pointers to the freed copies).
    if let Some(hc) = call1(HANDLING_CONTAINER, u64::from(id)).filter(|&h| h > 0x10000)
        && readable(hc + 0x60, 1)
    {
        // SAFETY: the container's flag byte (readable above).
        unsafe { ((hc + 0x60) as *mut u8).write(1) };
    }
    let lock = base() + NATIVE_LOCK as u64;
    if call1(LOCK_ENTER, lock).is_none() {
        return;
    }
    // SAFETY: the game's refresh (wheel component, full = 1) under the guard.
    let done = unsafe { guarded(base() as usize + WHEEL_RESETUP, wc as usize, 1) }.is_ok();
    let _ = call1(LOCK_LEAVE, lock);
    tracing::info!(done, "horizon handling: wheels set up again");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reentered_car_keeps_its_stock_values_and_tune_flag() {
        let comps = Comps {
            chassis: Some(0x1111),
            wheels: Some(0x2222),
            suspension: None,
            downforce: None,
            drivetrain: Some(0x3333),
            engine: Some(0x4444),
        };
        let mut own = Own::default();
        own.shift_up_delay = 0.1;
        own.shift_down_delay = 0.035;
        remember_stock(0xdead_0001, 7, &comps, &own);
        remember_flags(0xdead_0001, 7, true);
        let (got, tuned) = remembered_stock(0xdead_0001, 7, &comps).expect("remembered");
        assert_eq!(got.shift_up_delay, 0.1);
        assert_eq!(got.shift_down_delay, 0.035);
        assert!(tuned);
        // A car with different components is not this record.
        let other = Comps { chassis: Some(0x9999), ..comps };
        assert!(remembered_stock(0xdead_0001, 7, &other).is_none());
    }

    #[test]
    fn a_shift_point_stays_below_the_redline_and_above_its_floor() {
        let (lo, hi) = shift_point_bounds(7000.0);
        assert_eq!((lo, hi), (3200.0, 6800.0));
        assert!(hi < 7000.0);
        let (lo, hi) = shift_point_bounds(0.0);
        assert_eq!((lo, hi), (3200.0, 6800.0));
    }
}

/// One stage of the read of a new car (its object, its component table, its own values); true once the car
/// is read and its tune can be written.
fn read_stage(v: Entity) -> bool {
    let mut guard = CAR.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_none_or(|c| c.vehicle != v) {
        super::forget_readable_pages();
        *guard = Some(Car::new(v));
        READY.store(false, Ordering::Relaxed);
        FAILED.store(false, Ordering::Relaxed);
        return false;
    }
    // The script handle can be handed to another vehicle: the cached object would then be a stale one.
    if guard.as_ref().is_some_and(|c| c.stage == Stage::Ready && c.id != 0 && rd::<u32>(c.ptr + 0x9c) != Some(c.id)) {
        super::forget_readable_pages();
        *guard = Some(Car::new(v));
        READY.store(false, Ordering::Relaxed);
        FAILED.store(false, Ordering::Relaxed);
        return false;
    }
    let Some(car) = guard.as_mut() else { return false };
    match car.stage {
        Stage::Ready => true,
        Stage::Object => {
            if let Some(ptr) = vehicle_ptr(v) {
                car.ptr = ptr;
                car.id = rd::<u32>(ptr + 0x9c).unwrap_or(0);
                car.stage = Stage::Table;
            }
            false
        }
        Stage::Table => {
            let (comps, slot_list) = comps(car.ptr);
            car.comps = comps;
            car.watch = watch(&slot_list);
            car.slots = slot_list;
            car.stage = Stage::Own;
            false
        }
        Stage::Own => {
            let ptr = car.ptr;
            let id = car.id;
            let (own, carried_tune) = match remembered_stock(ptr, id, &car.comps) {
                Some((own, tuned)) => (Some(own), tuned),
                None => (
                    read_own(&car.comps, car.id).map(|own| {
                        remember_stock(ptr, id, &car.comps, &own);
                        remember_flags(ptr, id, false);
                        own
                    }),
                    false,
                ),
            };
            car.carried_tune = carried_tune;
            match own {
                Some(own) => {
                    let up = |i: usize| own.axles.get(i).map_or(0.0, |a| a[2] * 100.0);
                    let down = |i: usize| own.axles.get(i).map_or(0.0, |a| a[3] * 100.0);
                    let (gears, ratios) = gear_stock(&own);
                    let stock_shift_point = if own.shift_point > 0.0 && own.redline > 1000.0 {
                        own.shift_point * own.redline
                    } else {
                        0.0
                    };
                    let mut torque_curve = [(0.0f32, 0.0f32); 32];
                    let torque_curve_len = own.torque_curve.len().min(torque_curve.len());
                    torque_curve[..torque_curve_len].copy_from_slice(&own.torque_curve[..torque_curve_len]);
                    tracing::info!(vehicle = format!("{ptr:#x}"), mass = own.mass, steer = own.steer, drive_bias = own.drive_bias, awd = ?own.awd, drive_grip = ?own.drive_grip, brake = own.brake, brake_bias = own.brake_bias, final_drive = own.final_drive, tyre_radius = own.tyre_radius, rim_radius = own.rim_radius, tyre_width = ?[own.tyre_width_front, own.tyre_width_rear], traction_bias = own.traction_bias, abs_bias = own.abs_bias, com = ?own.com, inertia = ?own.inertia, shift = ?[own.shift_up_delay, own.shift_down_delay], redline = own.redline, peak_torque = own.peak_torque, torque_curve = torque_curve_len, shift_point = own.shift_point, gears = own.gears, forward = gears, ratios = ?own.ratios, tyres = own.tyres.len(), axles = own.axles.len(), "horizon handling: the car's own values");
                    *STOCK_SEEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(Stock {
                        steer_deg: own.steer.to_degrees(),
                        brake_bias: own.brake_bias,
                        drive_bias: own.drive_bias,
                        mass_kg: own.mass,
                        gears,
                        ratios,
                        redline: own.redline,
                        peak_torque: own.peak_torque,
                        torque_curve,
                        torque_curve_len: torque_curve_len as u8,
                        shift_point: stock_shift_point,
                        front_drive: [own.awd[2], own.awd[3], own.awd[4], own.awd[5]],
                        drive_grip: own.drive_grip,
                        final_drive: own.final_drive,
                        tyre_radius: own.tyre_radius,
                        tyre_width_front: own.tyre_width_front,
                        tyre_width_rear: own.tyre_width_rear,
                        traction_bias: own.traction_bias,
                        abs_bias: own.abs_bias,
                        low_speed_traction_loss: own.low_speed_traction_loss,
                        travel_up_cm: [up(0), up(1)],
                        travel_down_cm: [down(0), down(1)],
                        com_long_cm: own.com[0] * 100.0,
                        com_height_cm: own.com[1] * 100.0,
                        inertia: own.inertia,
                        shift_up_ms: own.shift_up_delay * 1000.0,
                        shift_down_ms: own.shift_down_delay * 1000.0,
                        ..Stock::default()
                    });
                    car.own = own;
                    car.stock_at = Some(Instant::now());
                    FAILED.store(false, Ordering::Relaxed);
                }
                None => {
                    tracing::info!(vehicle = format!("{ptr:#x}"), chassis = car.comps.chassis.is_some(), wheels = car.comps.wheels.is_some(), suspension = car.comps.suspension.is_some(), downforce = car.comps.downforce.is_some(), "horizon handling: components not all found; off for this car");
                    *STOCK_SEEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
                    car.ptr = 0;
                    car.stock_at = None;
                    READY.store(false, Ordering::Relaxed);
                    FAILED.store(true, Ordering::Relaxed);
                }
            }
            car.stage = Stage::Ready;
            false
        }
    }
}

/// From the idle look, with the player in `v`: applies what is asked when it or the car changed (ten
/// times a second at most), and sets the wheels up again once the edits have settled.
pub(super) fn tick(v: Entity) {
    // The wheel re-setup queued after a change: it is the costly call (the game rebuilds the wheels, the
    // axles and the render state), so it waits for the edits to stop rather than running at every step of a
    // held slider.
    {
        let mut car = CAR.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = car.as_mut().filter(|c| c.vehicle == v)
            && c.resetup_at.is_some_and(|at| Instant::now() >= at)
        {
            let ptr = c.ptr;
            c.resetup_at = None;
            if ptr != 0 {
                resetup(ptr);
                c.set_up_at = Some(Instant::now());
                // The wheels are on the new suspension now: seat the car on the ground again so its
                // body and wheels match before the next tick.
                let _ = super::call(super::SET_VEHICLE_ON_GROUND_PROPERLY, &[v.0[0], v.0[1], 0, 0, 0]);
                // The game's own set-up may write the model's values back over the components the tune is
                // in, or replace the components themselves: the table is read again before anything is
                // written, so the tune never goes into copies the game has freed or put aside.
                super::forget_readable_pages();
                let (fresh, slot_list) = comps(ptr);
                c.comps = fresh;
                c.slots = slot_list;
                c.watch = watch(&c.slots);
                c.owned.clear();
                c.applied = None;
                // What the components hold once the game has set the wheels up again: were the game to
                // re-copy the handling from the model's own data here, the edits would be gone.
                let axle = c.comps.suspension.and_then(|s| rd::<u64>(s + 0x08));
                tracing::info!(
                    spring = axle.and_then(|a| rd::<f32>(a + 0xb4)).unwrap_or(-1.0),
                    spring_b = axle.and_then(|a| rd::<f32>(a + 0xb8)).unwrap_or(-1.0),
                    raise = axle.and_then(|a| rd::<f32>(a + 0x9c)).unwrap_or(-1.0),
                    bias = c.comps.wheels.and_then(|w| rd::<f32>(w + 0x60)).unwrap_or(-1.0),
                    "horizon handling: after set-up"
                );
            }
        }
    }
    {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
            return;
        }
        *last = Some(Instant::now());
    }
    // A car not read yet: one stage of its read a look.
    if !read_stage(v) {
        return;
    }
    let (want, _) = *WANT.lock().unwrap_or_else(|e| e.into_inner());
    let mut car = CAR.lock().unwrap_or_else(|e| e.into_inner());
    // The game can replace a car's components of its own (a rebuild, an upgrade, a mod item put on). The
    // object and the car's own values are still the car's: only the slots are read again. Reading the whole
    // car here, as this used to, is what made every rebuild cost a frame (2026-12-22).
    let replaced = car.as_ref().is_some_and(|c| {
        c.ptr != 0 && !c.watch.is_empty() && c.watch.iter().any(|&(at, comp)| rd::<u64>(at) != Some(comp))
    });
    if replaced {
        let pending = REBIND_PENDING.load(Ordering::Relaxed);
        // Once a second at most: were the game to replace them every look, the tune would be cloned again
        // and again for nothing. A height item's replacement is an edit and is handled at once.
        let mut at = REPLACED_AT.lock().unwrap_or_else(|e| e.into_inner());
        if pending || at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
            *at = Some(Instant::now());
            if pending {
                REBIND_PENDING.store(false, Ordering::Relaxed);
            }
            tracing::info!("horizon handling: the car's components were replaced; the tune is put on again");
            if let Some(c) = car.as_mut() {
                super::forget_readable_pages();
                let (comps, slot_list) = comps(c.ptr);
                c.comps = comps;
                c.watch = watch(&slot_list);
                c.slots = slot_list;
                c.owned.clear();
                c.applied = None;
                // The components the game just put in carry its own changes (a height item's modifiers):
                // read the car's own values again so the tune is written over those, not over the old ones.
                if let Some(mut fresh) = read_own(&c.comps, c.id) {
                    // The fresh components are the car's own again (plus the game's own changes): remember
                    // them as the stock, so a later entry does not take this read for a tuned one.
                    let stock = fresh.clone();
                    // Keep what the transmission object gave once it was seen; before that the drivetrain
                    // component's ratios read with the fresh components are the better ones.
                    if c.own.gearbox != 0 {
                        fresh.gearbox = c.own.gearbox;
                        fresh.gears = c.own.gears;
                        fresh.ratios = c.own.ratios.clone();
                    }
                    c.own = fresh;
                    c.carried_tune = false;
                    remember_stock(c.ptr, c.id, &c.comps, &stock);
                    remember_flags(c.ptr, c.id, false);
                }
                // A rebuild right after the wheels were set up is the set-up's own echo (the game re-copies
                // the model's values when it rebuilds): the tune goes back in, and no second set-up is asked
                // for, or the car would rebuild itself every `RESETUP_AFTER` — half a second — frame after
                // frame (2026-12-23). A rebuild later than that is an edit's doing (a part put on, an
                // upgrade), and there the wheels really are on the components just replaced: one set-up.
                // A height item's rebuild is always an edit: its wheels must be bound to the new raise.
                if pending || !c.set_up_at.is_some_and(|at| at.elapsed() < Duration::from_secs(2)) {
                    c.resetup_for = None;
                    c.rebind = true;
                }
            }
        }
        return;
    }
    let Some(car) = car.as_mut().filter(|c| c.ptr != 0) else { return };
    if car.own.redline <= 0.0 {
        car.own.redline = redline_of(car.id);
    }
    publish_tyre_radius(car.id);
    #[cfg(feature = "debug")]
    probe_gearbox(car.ptr);
    let relearned = learn_gearbox(car);
    // The full menu waits for the own values, and for the gearbox tables when the game exposes them.
    if car.stock_at.is_some()
        && (car.own.gearbox != 0 || car.stock_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(1500)))
    {
        READY.store(true, Ordering::Relaxed);
    }
    if let Some(dt) = car.comps.drivetrain
        && car.own.gearbox > 0x10000
        && rd::<u64>(car.own.gearbox) == Some(car.ptr)
    {
        let settings = rd::<u64>(car.own.gearbox + 0x08);
        if settings != Some(dt)
            && settings
                .and_then(|s| rd::<u64>(s))
                .and_then(|vt| vt.checked_sub(base()))
                .is_some_and(|rva| rva as usize == VT_DRIVETRAIN)
        {
            wr_ptr(car.own.gearbox + 0x08, dt);
        }
    }
    if car.applied == Some(want) {
        // The transmission object was rebuilt: put the gearbox tune on the new tables.
        if relearned {
            write_gearbox(car.ptr, &car.own, &want, None, false);
            remember_flags(car.ptr, car.id, want != STOCK);
        }
        if car.rebind {
            car.resetup_at = Some(Instant::now() + RESETUP_AFTER);
            car.resetup_for = Some(want);
            car.rebind = false;
        }
        return;
    }
    // Stock asked of a car never edited (or a car that still carries an old tune of ours): put the
    // car's own values back if it was carrying our tune.
    if car.applied.is_none() && want == STOCK {
        if car.carried_tune {
            write(&car.comps, &car.own, &want, None, true);
            write_gearbox(car.ptr, &car.own, &want, None, true);
            car.carried_tune = false;
            car.resetup_at = Some(Instant::now() + RESETUP_AFTER);
            car.resetup_for = Some(want);
        }
        remember_flags(car.ptr, car.id, false);
        car.applied = Some(want);
        if car.rebind {
            car.resetup_at = Some(Instant::now() + RESETUP_AFTER);
            car.resetup_for = Some(want);
            car.rebind = false;
        }
        return;
    }
    // The table is the one read when the car was entered (no game call at every step of a slider): the
    // clones of the first edit are in it, and the components it holds are checked every look, so one the
    // game has replaced starts the car over above instead of being written into.
    // The components are made the car's own once (a clone each), and every step of a slider then writes
    // straight into them: the clone is skipped on the steps after the first.
    let mut made_own = false;
    let old_dt = car.comps.drivetrain;
    for i in 0..car.slots.len() {
        let (at, comp) = car.slots[i];
        let Some(rva) = kind(comp) else { continue };
        let Some(owned) = make_own(at, comp, &mut car.owned) else {
            tracing::warn!(component = format!("{comp:#x}"), "horizon handling: could not make a component the car's own; not edited");
            car.applied = Some(want);
            return;
        };
        // The slot now points at the car's own copy: the cached table has to follow it, or the next step
        // would see the stock component again and clone another copy (which the physics never reads).
        made_own |= owned != comp;
        car.slots[i].1 = owned;
        match rva {
            VT_CHASSIS => car.comps.chassis = Some(owned),
            VT_WHEELS => car.comps.wheels = Some(owned),
            VT_SUSPENSION => car.comps.suspension = Some(owned),
            VT_DOWNFORCE => car.comps.downforce = Some(owned),
            VT_DRIVETRAIN => car.comps.drivetrain = Some(owned),
            _ => {}
        }
    }
    // The components the tune is written into, as the car carries them now: only the first edit of a car
    // changes them, so the list is built once and left alone after that.
    if made_own {
        car.watch = watch(&car.slots);
        // The stock values stay the car's; only the components they are written into changed.
        remember_comps(car.ptr, car.id, &car.comps);
    }
    // The transmission object keeps the drivetrain component it was built with: when the tune's copy
    // replaces it, point the object at the copy so the shift delays are read from the one written.
    if let Some(dt) = car.comps.drivetrain
        && car.comps.drivetrain != old_dt
        && let Some(old) = old_dt
        && car.own.gearbox > 0x10000
        && rd::<u64>(car.own.gearbox) == Some(car.ptr)
        && rd::<u64>(car.own.gearbox + 0x08) == Some(old)
    {
        wr_ptr(car.own.gearbox + 0x08, dt);
    }
    let force = car.carried_tune;
    write(&car.comps, &car.own, &want, car.applied, force);
    write_gearbox(car.ptr, &car.own, &want, car.applied, force);
    car.carried_tune = false;
    remember_flags(car.ptr, car.id, want != STOCK);
    // The wheels are set up again only for what they cache (the tyres, the suspension, the drive shares):
    // a change to anything else — the chassis, the steer lock, the brakes, the downforce, the gearbox — is
    // read live and costs no frame at all. And only once for a given tune: putting the same values back
    // after the game has rebuilt the components asks for no set-up again, or the car would rebuild itself
    // about once a second, frame after frame (2026-12-22).
    let wheels = car.rebind
        || (car.applied.is_none_or(|was| needs_resetup(was, want)) && car.resetup_for != Some(want));
    if wheels {
        car.resetup_at = Some(Instant::now() + RESETUP_AFTER);
        car.resetup_for = Some(want);
        car.rebind = false;
    }
    car.applied = Some(want);
    let mut logged = WRITTEN_AT.lock().unwrap_or_else(|e| e.into_inner());
    if logged.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
        *logged = Some(Instant::now());
        // Read back what was just written: if the numbers are here but the car does not change, the game
        // is reading another copy; if they are not, the write itself was refused.
        let (bias, front_axle) = car.comps.wheels.map_or((-1.0, -1.0), |w| {
            (rd::<f32>(w + 0x60).unwrap_or(-1.0), rd::<f32>(w + 0x114).unwrap_or(-1.0))
        });
        tracing::info!(wheels, bias, front_axle, "horizon handling: values written");
    }
}

/// Whether the wheels and axles have to be set up again after an edit. They cache the values they were set
/// up from — the tyres and the suspension (axle +0x08 its suspension entry, wheel +0x1178 its tyre entry)
/// and, it turns out, the drive shares too (a power split alone changed nothing until the wheels were set up
/// again). Everything else — mass, drag, steer lock, brakes, downforce, gearbox — is read live through the
/// components, so it costs no frame.
fn needs_resetup(a: Handling, b: Handling) -> bool {
    let live = |mut h: Handling| {
        h.mass = 1.0;
        h.drag = 1.0;
        h.steer = 1.0;
        h.brake = 1.0;
        h.brake_bias = None;
        h.handbrake = 1.0;
        h.downforce_front = 1.0;
        h.downforce_rear = 1.0;
        h.ratios = [1.0; 8];
        h.shift_point = None;
        h.final_drive = 1.0;
        h.com_long = None;
        h.com_height = None;
        h.inertia = [None; 3];
        h.shift_up_delay = None;
        h.shift_down_delay = None;
        h
    };
    live(a) != live(b)
}
