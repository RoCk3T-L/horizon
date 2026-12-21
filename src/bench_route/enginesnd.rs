//! HORIZON engine sound swap: the player's car takes another car's engine sound (exhaust included; in this
//! game the exhaust lives in the engine object) and keeps playing it at its own upgrade levels, which the
//! game's upgrade items set as audio variables on the car itself (static analysis 2026-12-07,
//! `~/modref/handling-re/enginesound/ENGINESOUND.md`).
//!
//! As the game's own component-list native does per entry, under the natives' lock: the car's audio entity
//! (`0x144dd3120(id)`, a car when +0x33c is 3), its component map (+0x1b0), the engine object looked up by
//! hash in the audio game-object database (`0x145171e80(db, hash, ref)`, db at `0x14764e3a0`), then the
//! engine slot pointed at it (`0x1406c8b20(map, ref, 0, "engine", null)`, which crossfades to the new
//! engine). Checked once a second, set again if the game rebuilt it. Back to stock: the car's audio set up
//! again from its model (`0x144ec35b0(vehicle, 8, 1)`).

use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{BASE, Entity, guarded, guarded3, readable};

pub use super::engine_sounds::ENGINE_SOUNDS;

const AUDIO_ENTITY: usize = 0x4dd_3120;
const GAME_OBJECTS: usize = 0x764_e3a0;
const LOOKUP: usize = 0x517_1e80;
const SLOT_OF: usize = 0x4dd_9c90;
const SET_COMPONENT: usize = 0x6c_8b20;
const AUDIO_REINIT: usize = 0x4ec_35b0;
const NATIVE_LOCK: usize = 0xaad_44e0;
const LOCK_ENTER: usize = 0x4b40;
const LOCK_LEAVE: usize = 0x4d9_dab0;
/// joaat("engine"): the component's name.
const ENGINE: u32 = 0x1324_c9da;

struct State {
    want: Option<u32>,
    /// The car it was done on: (vehicle, audio entity, engine object set, its hash).
    done: Option<(Entity, u64, u64, u32)>,
    at: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State { want: None, done: None, at: None });

/// The engine sound (object hash, `ENGINE_SOUNDS`) asked for the player's car; none: its own.
pub fn set(engine: Option<u32>) {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).want = engine;
}

/// Whether there is anything to do or keep up.
pub fn active() -> bool {
    let st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.want.is_some() || st.done.is_some()
}

fn base() -> usize {
    BASE.load(Ordering::Relaxed)
}

fn rd<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: checked readable for its size first.
    readable(at, std::mem::size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

#[repr(C)]
struct Five {
    f: usize,
    a: [usize; 5],
}

unsafe extern "system" fn five(args: *const Five, _: usize) -> u64 {
    // SAFETY: the caller's promise: `f` takes five integer arguments.
    unsafe {
        let x = &*args;
        std::mem::transmute::<usize, unsafe extern "system" fn(usize, usize, usize, usize, usize) -> u64>(x.f)(
            x.a[0], x.a[1], x.a[2], x.a[3], x.a[4],
        )
    }
}

fn guarded5(f: usize, a: [usize; 5]) -> bool {
    let args = Five { f, a };
    // SAFETY: the trampoline takes two integer arguments; `args` lives across the call.
    unsafe { guarded(five as *const () as usize, &args as *const Five as usize, 0) }.is_ok()
}

fn audio_entity(ptr: u64) -> Option<u64> {
    let id: u32 = rd(ptr + 0x9c)?;
    // SAFETY: the game's lookup (entity id) under the guard.
    let ent = unsafe { guarded(base() + AUDIO_ENTITY, id as usize, 0) }.ok().filter(|&e| e > 0x10000)?;
    (rd::<i32>(ent + 0x33c) == Some(3)).then_some(ent)
}

/// The engine object now in the car's engine slot.
fn engine_now(ent: u64) -> Option<u64> {
    // SAFETY: the game's slot lookup (map, name) under the guard.
    let slot = unsafe { guarded(base() + SLOT_OF, (ent + 0x1b0) as usize, ENGINE as usize) }.ok().filter(|&s| s > 0x10000)?;
    rd(slot + 0x10)
}

/// Points the car's engine slot at engine object `hash`; the object set.
fn swap(ent: u64, hash: u32) -> Option<u64> {
    let db: u64 = rd(base() as u64 + GAME_OBJECTS as u64).filter(|&d| d > 0x10000)?;
    let mut reference = Box::new([0u64; 2]);
    // SAFETY: the game's game-object lookup (db, hash, ref out) under the guard; `reference` lives across.
    let found = unsafe { guarded3(base() + LOOKUP, db as usize, hash as usize, reference.as_mut_ptr() as usize) }.ok()?;
    if found & 0xff == 0 || reference[0] < 0x10000 {
        return None;
    }
    let lock = base() + NATIVE_LOCK;
    // SAFETY: the natives' recursive lock, entered and left around the set as the game's native does.
    unsafe { guarded(base() + LOCK_ENTER, lock, 0) }.ok()?;
    let ok = guarded5(base() + SET_COMPONENT, [(ent + 0x1b0) as usize, reference.as_ptr() as usize, 0, ENGINE as usize, 0]);
    // SAFETY: as above.
    let _ = unsafe { guarded(base() + LOCK_LEAVE, lock, 0) };
    ok.then_some(reference[0])
}

/// From the idle look with the player in `v` (none: on foot) and its object `ptr`.
pub(super) fn tick(v: Option<Entity>, ptr: Option<u64>) {
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let (Some(v), Some(ptr)) = (v, ptr) else { return };
    match (st.want, st.done) {
        (None, None) => {}
        (None, Some((car, _, _, _))) => {
            if car == v {
                // SAFETY: the game's audio re-init request (vehicle, bit 8, set) under the guard.
                let _ = guarded3_ok(base() + AUDIO_REINIT, ptr as usize, 8, 1);
                tracing::info!("horizon engine sound: back to the car's own");
            }
            st.done = None;
        }
        (Some(hash), done) => {
            if done.is_some_and(|d| d.0 == v && d.3 == hash) && st.at.is_some_and(|t| now.duration_since(t) < Duration::from_secs(1)) {
                return;
            }
            st.at = Some(now);
            let Some(ent) = audio_entity(ptr) else { return };
            if let Some((car, e, set, h)) = done
                && car == v
                && h == hash
                && e == ent
                && engine_now(ent) == Some(set)
            {
                return;
            }
            match swap(ent, hash) {
                Some(set) => {
                    tracing::info!(engine = format!("{hash:#010x}"), "horizon engine sound: swapped");
                    st.done = Some((v, ent, set, hash));
                }
                None => tracing::warn!(engine = format!("{hash:#010x}"), "horizon engine sound: not swapped"),
            }
        }
    }
}

fn guarded3_ok(f: usize, a: usize, b: usize, c: usize) -> bool {
    // SAFETY: a game function of three integer arguments, under the guard.
    unsafe { guarded3(f, a, b, c) }.is_ok()
}
