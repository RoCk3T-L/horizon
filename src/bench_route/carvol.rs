//! HORIZON car volume: the player's car's sounds (engine and exhaust among them) made louder, in dB
//! (static analysis 2026-12-07, `~/modref/handling-re/audio/AUDIO.md`).
//!
//! The car's audio entity (`0x144dd3120(entity id)`, cars' vtable 0x146628eb0) holds a volume offset in dB at
//! +0x308 that every one of its sounds adds each frame; the game eases it toward its volume category's target
//! (`0x14506cac0(entity)`, f32) while +0x310 bit 0 is set. With a boost asked: the easing is stopped and the
//! offset held at target + boost. With none: the easing is let back on (it glides back at 25 dB/s).

use std::sync::Mutex;
use std::sync::atomic::Ordering;

use super::{BASE, Entity, guarded, readable, writable};

const AUDIO_ENTITY: usize = 0x4dd_3120;
const CATEGORY_TARGET: usize = 0x506_cac0;
const CAR_VTABLE: usize = 0x662_8eb0;
const COMPONENT_OF: usize = 0x4dd_9c70;
/// joaat("engine").
const ENGINE: u32 = 0x1324_c9da;

static BOOST: Mutex<f32> = Mutex::new(0.0);
/// The cam preset (0 off, 1 mild, 2 street, 3 race) and the engine's revs now (f32 bits, from the gearbox).
static CAM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static RPM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// The held audio entity's category target (f32 bits), for the fast pulse.
static TARGET: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

/// A cammed idle: the car's sound dips and swells in an uneven beat at low revs (a big cam's lope), fading out
/// by about 2,500 rpm. 0 off, 1 mild, 2 street, 3 race, 4 slow chug, 5 fast lope. Only the sound: the engine's
/// revs are left alone, so the car does not creep.
pub fn set_cam(preset: u32) {
    CAM.store(preset.min(5), Ordering::Relaxed);
}

/// The lope's offset (dB) now: an even chop, a short bark then a dip held to the next beat ("chug chug chug";
/// a strong-weak pattern sounded like a gallop, 2026-12-07), only at idle: under about 800 rpm and not while
/// the revs are falling back from a blip (it played on every rev drop).
fn lope_db() -> f32 {
    let cam = CAM.load(Ordering::Relaxed);
    if cam == 0 {
        return 0.0;
    }
    let rpm = f32::from_bits(RPM.load(Ordering::Relaxed));
    let t = START.get_or_init(std::time::Instant::now).elapsed().as_secs_f32();
    // How fast the revs fall (rpm a second), smoothed.
    static LAST: Mutex<(f32, f32, f32)> = Mutex::new((0.0, 0.0, 0.0));
    let falling = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let dt = t - last.0;
        if dt > 0.02 {
            let rate = (last.1 - rpm) / dt;
            last.2 += (rate - last.2) * (dt * 6.0).min(1.0);
            *last = (t, rpm, last.2);
        }
        last.2
    };
    // Only at the idle itself: chugging on up to 1,150 rpm made the sound break up between 800 and 1,200
    // (2026-12-07). Full under 780 rpm, gone by 850.
    let fade = ((850.0 - rpm) / 70.0).clamp(0.0, 1.0) * ((400.0 - falling) / 300.0).clamp(0.0, 1.0);
    if rpm < 200.0 || fade <= 0.0 {
        return 0.0;
    }
    // (dB deep, beats per crank turn): mild, street, race, slow chug, heavy chug. All slow enough to hear the
    // gaps (the faster ones sounded like a buzz, 2026-12-07; slow chug was the one that sounded right).
    let (depth, rate) = [(0.0, 0.5), (9.0, 0.3), (12.0, 0.27), (15.0, 0.23), (14.0, 0.25), (18.0, 0.2)][cam.min(5) as usize];
    let beats = t * rpm / 60.0 * rate;
    let phase = beats.fract();
    // Each beat nearly as strong as the last, a touch uneven.
    let strength = [1.0, 0.9, 0.97, 0.88][(beats as u64 % 4) as usize];
    let shape = if phase < 0.22 { 0.25 } else if phase < 0.3 { 0.25 - 1.25 * (phase - 0.22) / 0.08 } else { -1.0 };
    depth * strength * shape * fade
}

/// The car's engine settings object (the engine sound component's +0x48 → +0x10): its master volume
/// (+0x2c, s32 in 0.01 dB) plays the engine and exhaust only, so the cam chops them and not the tyres.
/// Shared by the cars of that model (or engine sound): the original kept and put back.
static ENGINE_SET: Mutex<Option<(u64, i32)>> = Mutex::new(None);

fn engine_settings(ent: u64) -> Option<u64> {
    // SAFETY: the game's component lookup (map, name) under the guard.
    let eng = unsafe { super::guarded(base() + COMPONENT_OF, (ent + 0x1b0) as usize, ENGINE as usize) }.ok().filter(|&e| e > 0x10000)?;
    let p: u64 = rd(eng + 0x48)?;
    let obj: u64 = rd(p + 0x10)?;
    (obj > 0x10000 && writable(obj + 0x2c, 4)).then_some(obj)
}

fn put_back_engine() {
    if let Some((obj, orig)) = ENGINE_SET.lock().unwrap_or_else(|e| e.into_inner()).take()
        && writable(obj + 0x2c, 4)
    {
        // SAFETY: the engine settings object's master volume (writable above), its own value again.
        unsafe { ((obj + 0x2c) as *mut i32).write_unaligned(orig) };
    }
}

fn write_lope() {
    let mut set = ENGINE_SET.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((obj, orig)) = *set
        && writable(obj + 0x2c, 4)
    {
        // SAFETY: as above.
        unsafe { ((obj + 0x2c) as *mut i32).write_unaligned(orig + (lope_db() * 100.0) as i32) };
    } else {
        *set = None;
    }
}

/// Many times a second (each script tick): the held car's offset with the lope.
pub(super) fn pulse() {
    if CAM.load(Ordering::Relaxed) == 0 {
        return;
    }
    // At most every 12 ms (the script tick runs many times a frame).
    static LAST_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now_ms = START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64;
    if now_ms.saturating_sub(LAST_MS.load(Ordering::Relaxed)) < 12 {
        return;
    }
    LAST_MS.store(now_ms, Ordering::Relaxed);
    let Some(ent) = *HELD.lock().unwrap_or_else(|e| e.into_inner()) else { return };
    if !rd::<u64>(ent).is_some_and(|vt| vt == (base() + CAR_VTABLE) as u64) {
        return;
    }
    write_lope();
}
/// The audio entity whose easing was stopped (to give it back).
static HELD: Mutex<Option<u64>> = Mutex::new(None);

/// dB added to the player's car's sounds (0: the game's own).
pub fn set(db: f32) {
    *BOOST.lock().unwrap_or_else(|e| e.into_inner()) = db.clamp(0.0, 18.0);
}

fn base() -> usize {
    BASE.load(Ordering::Relaxed)
}

fn rd<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: checked readable for its size first.
    readable(at, std::mem::size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

unsafe extern "system" fn float_ret(args: *const [usize; 2], _: usize) -> u64 {
    // SAFETY: the caller's promise: `f(a) -> f32`.
    unsafe {
        let [f, a] = *args;
        u64::from(std::mem::transmute::<usize, unsafe extern "system" fn(usize) -> f32>(f)(a).to_bits())
    }
}

fn target_db(ent: u64) -> Option<f32> {
    let args = [base() + CATEGORY_TARGET, ent as usize];
    // SAFETY: the trampoline takes two integer arguments; `args` lives across the call.
    let r = unsafe { guarded(float_ret as *const () as usize, &args as *const [usize; 2] as usize, 0) }.ok()?;
    Some(f32::from_bits(r as u32)).filter(|v| v.is_finite())
}

fn release(ent: u64) {
    put_back_engine();
    if let Some(flags) = rd::<u8>(ent + 0x310) {
        // SAFETY: the audio entity's flag byte (read above).
        unsafe { ((ent + 0x310) as *mut u8).write(flags | 1) };
    }
}

/// From the idle look with the player in `v` (or none: on foot).
pub(super) fn tick(v: Option<Entity>) {
    let boost = *BOOST.lock().unwrap_or_else(|e| e.into_inner());
    let mut held = HELD.lock().unwrap_or_else(|e| e.into_inner());
    let ent = (boost > 0.0 || CAM.load(Ordering::Relaxed) > 0)
        .then(|| v.and_then(super::handling::vehicle_ptr))
        .flatten()
        .and_then(|ptr| rd::<u32>(ptr + 0x9c))
        // SAFETY: the game's lookup (entity id) under the guard.
        .and_then(|id| unsafe { guarded(base() + AUDIO_ENTITY, id as usize, 0) }.ok())
        .filter(|&e| e > 0x10000 && rd::<u64>(e).is_some_and(|vt| vt == (base() + CAR_VTABLE) as u64));
    if let Some(old) = *held
        && Some(old) != ent
    {
        release(old);
        *held = None;
    }
    let Some(ent) = ent else { return };
    let (Some(target), Some(flags)) = (target_db(ent), rd::<u8>(ent + 0x310)) else { return };
    // SAFETY: the car audio entity's easing flag and volume offset (read above).
    unsafe {
        ((ent + 0x310) as *mut u8).write(flags & !1);
        ((ent + 0x308) as *mut f32).write_unaligned(target + boost);
    }
    TARGET.store(target.to_bits(), Ordering::Relaxed);
    // The engine settings the cam chops (looked up again each time: an engine sound swap changes them).
    if CAM.load(Ordering::Relaxed) > 0 {
        let now = engine_settings(ent);
        let held_obj = ENGINE_SET.lock().unwrap_or_else(|e| e.into_inner()).map(|s| s.0);
        if now != held_obj {
            put_back_engine();
            if let Some(obj) = now
                && let Some(orig) = rd::<i32>(obj + 0x2c)
            {
                *ENGINE_SET.lock().unwrap_or_else(|e| e.into_inner()) = Some((obj, orig));
            }
        }
    } else {
        put_back_engine();
    }
    if held.is_none() {
        tracing::info!(entity = format!("{ent:#x}"), target, boost, "horizon car volume: held");
    }
    *held = Some(ent);
}
