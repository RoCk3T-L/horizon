//! HORIZON free stance: camber, track width and tyre width of the player's car's wheels, set
//! through the game's own per-wheel setters (static analysis 2026-12-07, `~/modref/handling-re/stance/STANCE.md`).
//!
//! The wheels: `get_veh_wheel_comp(vehicle+0x9c)`, count +0x94, array +0x98; each wheel's bone +0x11a0
//! (0x1e/0x1f front, 0x20/0x21 rear). Fields: camber (radians) +0x12a8, track offset (m) +0x12b4, tyre width
//! +0x1298. Camber and track must go through their setters (they move
//! the wheel's parts by the change from the last value); then the axles are rebuilt (0x1405ed160). A game
//! refresh (a mod item put on or off) puts the wheels back to the model's, so what is asked is set again
//! once a second.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::{BASE, Entity, guarded, readable};

const GET_WHEEL_COMP: usize = 0x515_d910;
const SET_CAMBER: usize = 0x5f_1ab0;
const SET_TRACK: usize = 0x5f_1480;
const SET_WIDTH: usize = 0x5e_f6c0;
const REBUILD_AXLES: usize = 0x5e_d160;
const DRAW_OBJECT: usize = 0x66_f0d0;
const RENDER_NOTIFY: usize = 0x586_ce60;

/// What the menu asks: changes from the car's own (degrees of camber, metres of track per side) and a
/// multiplier of its tyre width. The width is asked an axle at a time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stance {
    pub camber_front: f32,
    pub camber_rear: f32,
    pub track_front: f32,
    pub track_rear: f32,
    pub width_front: f32,
    pub width_rear: f32,
}

pub const STOCK: Stance = Stance {
    camber_front: 0.0,
    camber_rear: 0.0,
    track_front: 0.0,
    track_rear: 0.0,
    width_front: 1.0,
    width_rear: 1.0,
};

struct Car {
    vehicle: Entity,
    /// Per wheel: (wheel, front, own camber, own track, own width).
    wheels: Vec<(u64, bool, [f32; 3])>,
    wheel_comp: u64,
    applied: Option<Stance>,
    at: Option<Instant>,
}

static WANT: Mutex<Stance> = Mutex::new(STOCK);
static CAR: Mutex<Option<Car>> = Mutex::new(None);
/// The car's own tyre width, front and rear (bits; 0: not read yet), published for the menu.
static OWN_WIDTH: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];

/// The car's own tyre width, front or rear, as read from its wheels (the mean of the axle's), in the
/// game's own unit.
pub fn own_width(front: bool) -> Option<f32> {
    match OWN_WIDTH[usize::from(front)].load(Ordering::Relaxed) {
        0 => None,
        bits => Some(f32::from_bits(bits)),
    }
}

fn publish_widths(wheels: &[(u64, bool, [f32; 3])]) {
    for front in [true, false] {
        let mut sum = 0.0;
        let mut n = 0.0;
        for (_, f, own) in wheels {
            if *f == front {
                sum += own[2];
                n += 1.0;
            }
        }
        let bits = if n > 0.0 { (sum / n).to_bits() } else { 0 };
        OWN_WIDTH[usize::from(front)].store(bits, Ordering::Relaxed);
    }
}

pub fn set(s: Stance) {
    *WANT.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

fn base() -> usize {
    BASE.load(Ordering::Relaxed)
}

fn rd<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: checked readable for its size first.
    readable(at, std::mem::size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

#[repr(C)]
struct FloatArgs {
    f: usize,
    w: u64,
    a: f32,
    flag: u8,
    kind: u8,
}

unsafe extern "system" fn float_trampoline(args: *const FloatArgs, _: usize) -> u64 {
    // SAFETY: the caller's promise: `f` is the game's setter of the kind named.
    unsafe {
        let a = &*args;
        match a.kind {
            0 => std::mem::transmute::<usize, unsafe extern "system" fn(u64, f32)>(a.f)(a.w, a.a),
            _ => std::mem::transmute::<usize, unsafe extern "system" fn(u64, f32, u8)>(a.f)(a.w, a.a, a.flag),
        }
    }
    0
}

/// Calls a wheel setter (`kind` 0: (wheel, f32); 1: (wheel, f32, u8)) under the guard.
fn setter(rva: usize, kind: u8, w: u64, a: f32, flag: u8) -> bool {
    let args = FloatArgs { f: base() + rva, w, a, flag, kind };
    // SAFETY: the trampoline takes two integer arguments; `args` lives across the call.
    unsafe { guarded(float_trampoline as *const () as usize, &args as *const FloatArgs as usize, 0) }.is_ok()
}

fn read_car(v: Entity) -> Option<Car> {
    let ptr = super::handling::vehicle_ptr(v)?;
    let id: u32 = rd(ptr + 0x9c)?;
    // SAFETY: the game's getter (entity id) under the guard.
    let wc = unsafe { guarded(base() + GET_WHEEL_COMP, id as usize, 0) }.ok().filter(|&w| w > 0x10000)?;
    let n: i32 = rd(wc + 0x94)?;
    let arr: u64 = rd(wc + 0x98)?;
    if !(1..=10).contains(&n) || arr < 0x10000 {
        return None;
    }
    let mut wheels = Vec::new();
    for i in 0..n as u64 {
        let w: u64 = rd(arr + i * 8)?;
        let bone: i16 = rd(w + 0x11a0)?;
        let own = [rd(w + 0x12a8)?, rd(w + 0x12b4)?, rd(w + 0x1298)?];
        wheels.push((w, matches!(bone, 0x1e | 0x1f), own));
    }
    tracing::info!(wheels = wheels.len(), own = ?wheels.iter().map(|w| w.2).collect::<Vec<_>>(), "horizon stance: the car's wheels");
    publish_widths(&wheels);
    Some(Car { vehicle: v, wheels, wheel_comp: wc, applied: None, at: None })
}

/// From the idle look with the player in `v`.
pub(super) fn tick(v: Entity) {
    let want = *WANT.lock().unwrap_or_else(|e| e.into_inner());
    let mut car = CAR.lock().unwrap_or_else(|e| e.into_inner());
    if car.as_ref().is_none_or(|c| c.vehicle != v) {
        for w in &OWN_WIDTH {
            w.store(0, Ordering::Relaxed);
        }
        // Read the car even with nothing asked of it: its own tyre widths are what the menu shows.
        let Some(mut c) = read_car(v) else { return };
        if want == STOCK {
            // Nothing asked: keep the reading for its widths, and leave the wheels alone.
            c.applied = Some(STOCK);
            *car = Some(c);
            return;
        }
        *car = Some(c);
    }
    let Some(c) = car.as_mut() else { return };
    let now = Instant::now();
    let changed = c.applied != Some(want);
    // Stock and already stock: nothing to keep up.
    if !changed && want == STOCK {
        return;
    }
    if !changed && c.at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
        return;
    }
    c.at = Some(now);
    // The wheels as they are now (a full refresh makes new wheel objects): by index, the own values kept.
    let Some(ptr) = super::handling::vehicle_ptr(v) else { return };
    let Some(id) = rd::<u32>(ptr + 0x9c) else { return };
    // SAFETY: the game's getter (entity id) under the guard.
    let Some(wc) = (unsafe { guarded(base() + GET_WHEEL_COMP, id as usize, 0) }).ok().filter(|&w| w > 0x10000) else { return };
    let (Some(n), Some(arr)) = (rd::<i32>(wc + 0x94), rd::<u64>(wc + 0x98)) else { return };
    if n as usize != c.wheels.len() || arr < 0x10000 {
        return;
    }
    c.wheel_comp = wc;
    for (i, wheel) in c.wheels.iter_mut().enumerate() {
        if let Some(w) = rd::<u64>(arr + i as u64 * 8).filter(|&w| w > 0x10000) {
            wheel.0 = w;
        }
    }
    let mut moved = false;
    for &(w, front, own) in &c.wheels {
        let (Some(camber), Some(track), Some(width)) =
            (rd::<f32>(w + 0x12a8), rd::<f32>(w + 0x12b4), rd::<f32>(w + 0x1298))
        else {
            continue;
        };
        let (dc, dt, dw) = if front {
            (want.camber_front, want.track_front, want.width_front)
        } else {
            (want.camber_rear, want.track_rear, want.width_rear)
        };
        let t_camber = own[0] + dc.to_radians();
        let t_track = own[1] + dt;
        let t_width = own[2] * dw;
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        if !near(camber, t_camber) {
            moved |= setter(SET_CAMBER, 0, w, t_camber, 0);
        }
        if !near(track, t_track) {
            moved |= setter(SET_TRACK, 0, w, t_track, 0);
        }
        if !near(width, t_width) {
            moved |= setter(SET_WIDTH, 1, w, t_width, 1);
        }
    }
    if moved {
        // SAFETY: the game's axle rebuild (wheel component, null) under the guard.
        let _ = unsafe { guarded(base() + REBUILD_AXLES, c.wheel_comp as usize, 0) };
        // The render side's cached wheel geometry follows the notify the game sends after its own wheel
        // refresh (`0x14586ce60(*(0x14066f0d0(id)+0x1d8))`); without it a new width was never drawn (2026-12-07).
        // SAFETY: the game's lookup (entity id) and notify, under the guard; the pointer read checked.
        if let Some(obj) = unsafe { guarded(base() + DRAW_OBJECT, id as usize, 0) }.ok().filter(|&o| o > 0x10000)
            && let Some(notifier) = rd::<u64>(obj + 0x1d8).filter(|&n| n > 0x10000)
        {
            let _ = unsafe { guarded(base() + RENDER_NOTIFY, notifier as usize, 0) };
        }
        if changed {
            tracing::info!(?want, "horizon stance: wheels set");
        }
    }
    c.applied = Some(want);
}
