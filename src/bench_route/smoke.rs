//! HORIZON burnout smoke: thick tyre smoke from the player's car's spinning wheels that lingers and fills the
//! area (static analysis 2026-12-07, `~/modref/handling-re/smoke/SMOKE.md`).
//!
//! The trigger is the game's own per-wheel slip (`0x144f51140(wheel+0xae0)`, |value|; about 1 at the edge of
//! grip, the stock burnout smoke ramps from 1 to 2..10), the same that drives the stock smoke, so it works in a
//! standing burnout, a rolling one and a drift alike. Per axle that slips: the stock burnout effect
//! (`wheel_core` / `wheel_burnout_hard`) looped on both its wheel bones, bigger; and, from level 2 on, the
//! lingering smoke (`scr_generic` / `scr_generic_lingering_smoke`) dropped where the wheels are, kept for some
//! seconds, so it builds up and drifts. All particle names are joaat hashes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use super::{
    BASE, Entity, GET_ENTITY_BONE_INDEX_BY_NAME, GET_WORLD_POSITION_OF_ENTITY_BONE, HAS_NAMED_PTFX_ASSET_LOADED,
    REQUEST_NAMED_PTFX_ASSET, SET_PARTICLE_FX_LOOPED_EVOLUTION, SET_PARTICLE_FX_LOOPED_SCALE, START_PTFX_LOOPED_AT_COORD,
    START_PTFX_LOOPED_ON_BONE, STOP_PARTICLE_FX_LOOPED, USE_PARTICLE_FX_ASSET, call, f, flag, guarded, int, readable,
};

const GET_WHEEL_COMP: usize = 0x515_d910;
const WHEEL_SLIP: usize = 0x4f5_1140;

const WHEEL_CORE: u32 = 0x3e27_3e61;
const BURNOUT: u32 = 0x0241_1b5c;
const SCR_GENERIC: u32 = 0x88bc_2f15;
const LINGERING: u32 = 0xafe2_46ee;
/// The stock burnout effect's evolutions: slip, temperatures, width, speed.
const EVO_SLIP: u32 = 0xe3fd_54c5;
const EVO_ONE: [u32; 4] = [0x6ce0_a51a, 0x990d_9aef, 0x5102_8ad6, 0x96be_eca0];
/// The wheel bones: front left, front right, rear left, rear right.
const BONES: [u32; 4] = [0xc563_2281, 0x07f7_a965, 0x6512_e1d6, 0x638b_e088];

/// Whether effects of our own are spawned too (off: see `tick`).
const SPAWNED: bool = false;

/// 0 off, 1 more, 2 thick, 3 huge.
static LEVEL: AtomicU32 = AtomicU32::new(0);

pub fn set_level(level: u32) {
    LEVEL.store(level.min(3), Ordering::Relaxed);
}

/// The game's per-vehicle wheel effect records (`vfxwheelinfo`, sorted table at title+0x9e2d580, its count at
/// +0x9e2d588; 16-byte entries `{u32 key, pad, info*}`): the burnout smoke's slip and temperature multipliers
/// (+0x10, +0x14) and the skid smoke's slip multiplier (+0x08). Raised with the level, the stock smoke starts
/// sooner and runs at full density more of the time; its size stays near the stock one, as bigger smoke came
/// through the car's windows (2026-12-07). All cars' records, the originals kept to put back.
const VFX_TABLE: u64 = 0x9e2_d580;
static VFX_ORIGINALS: Mutex<Vec<(u64, [f32; 3])>> = Mutex::new(Vec::new());
static VFX_LEVEL: AtomicU32 = AtomicU32::new(0);

fn vfx_records(level: u32) {
    if VFX_LEVEL.swap(level, Ordering::Relaxed) == level {
        return;
    }
    let base = base() as u64;
    let mut originals = VFX_ORIGINALS.lock().unwrap_or_else(|e| e.into_inner());
    if originals.is_empty() {
        let (Some(table), Some(count)) = (rd::<u64>(base + VFX_TABLE), rd::<u32>(base + VFX_TABLE + 8)) else { return };
        if table < 0x10000 || count == 0 || count > 4096 {
            return;
        }
        for i in 0..u64::from(count) {
            if let Some(info) = rd::<u64>(table + i * 16 + 8).filter(|&p| p > 0x10000)
                && let (Some(fric), Some(slip), Some(temp)) = (rd::<f32>(info + 0x08), rd::<f32>(info + 0x10), rd::<f32>(info + 0x14))
            {
                originals.push((info, [fric, slip, temp]));
            }
        }
        tracing::info!(records = originals.len(), "horizon smoke: the game's wheel effect records");
    }
    let [fric_k, slip_k, temp_k] = [[1.0, 1.0, 1.0], [1.3, 1.5, 1.5], [1.6, 2.0, 2.2], [2.0, 3.0, 3.0]][level.min(3) as usize];
    for &(info, [fric, slip, temp]) in originals.iter() {
        if readable(info + 0x08, 0x10) {
            // SAFETY: the game's wheel effect record (readable above): three floats of it.
            unsafe {
                ((info + 0x08) as *mut f32).write_unaligned(fric * fric_k);
                ((info + 0x10) as *mut f32).write_unaligned(slip * slip_k);
                ((info + 0x14) as *mut f32).write_unaligned(temp * temp_k);
            }
        }
    }
    tracing::info!(level, "horizon smoke: the game's wheel effect records set");
}

pub fn level() -> u32 {
    LEVEL.load(Ordering::Relaxed)
}

struct State {
    car: Option<Entity>,
    /// Bone indices (front left, front right, rear left, rear right), -1 none.
    bones: [i32; 4],
    /// Per bone: the looped effect's handle, and when its axle last slipped.
    loops: [Option<(i32, Instant)>; 4],
    /// The lingering smoke dropped: handle, when.
    lingering: Vec<(i32, Instant)>,
    dropped: Option<Instant>,
    /// Since when the tyres have been spinning (lingering smoke only after a second of it).
    spinning: Option<Instant>,
}

static STATE: Mutex<State> =
    Mutex::new(State { car: None, bones: [-1; 4], loops: [None; 4], lingering: Vec::new(), dropped: None, spinning: None });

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

fn slip(w: u64) -> Option<f32> {
    let args = [base() + WHEEL_SLIP, (w + 0xae0) as usize];
    // SAFETY: the game's read-only slip getter (wheel+0xae0) under the guard; `args` lives across the call.
    let r = unsafe { guarded(float_ret as *const () as usize, &args as *const [usize; 2] as usize, 0) }.ok()?;
    Some(f32::from_bits(r as u32).abs()).filter(|v| v.is_finite())
}

/// The most slip of the front and of the rear wheels.
fn axle_slip(ptr: u64) -> Option<(f32, f32)> {
    let id: u32 = rd(ptr + 0x9c)?;
    // SAFETY: the game's getter (entity id) under the guard.
    let wc = unsafe { guarded(base() + GET_WHEEL_COMP, id as usize, 0) }.ok().filter(|&w| w > 0x10000)?;
    let n: i32 = rd(wc + 0x94)?;
    let arr: u64 = rd(wc + 0x98)?;
    if !(1..=10).contains(&n) || arr < 0x10000 {
        return None;
    }
    let (mut front, mut rear) = (0f32, 0f32);
    for i in 0..n as u64 {
        let Some(w) = rd::<u64>(arr + i * 8).filter(|&w| w > 0x10000) else { continue };
        let Some(s) = slip(w) else { continue };
        match rd::<i16>(w + 0x11a0) {
            Some(0x1e | 0x1f) => front = front.max(s),
            _ => rear = rear.max(s),
        }
    }
    Some((front, rear))
}

fn loaded(asset: u32) -> bool {
    if call(HAS_NAMED_PTFX_ASSET_LOADED, &[u64::from(asset)]).is_ok_and(|r| r[0] & 0xff != 0) {
        return true;
    }
    let _ = call(REQUEST_NAMED_PTFX_ASSET, &[u64::from(asset)]);
    false
}

fn stop(h: i32) {
    let _ = call(STOP_PARTICLE_FX_LOOPED, &[int(h), flag(false)]);
}

fn stop_all(st: &mut State) {
    for l in st.loops.iter_mut() {
        if let Some((h, _)) = l.take() {
            stop(h);
        }
    }
    for (h, _) in st.lingering.drain(..) {
        stop(h);
    }
}

/// From the idle look, with the player in `v` (none: on foot) and its object `ptr`.
pub(super) fn tick(v: Option<Entity>, ptr: Option<u64>) {
    let level = level();
    vfx_records(level);
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    // Lingering smoke ages out whatever happens.
    let keep = Duration::from_secs(if level >= 3 { 8 } else { 6 });
    st.lingering.retain(|&(h, at)| {
        let live = now.duration_since(at) < keep;
        if !live {
            stop(h);
        }
        live
    });
    let (Some(v), Some(ptr)) = (v, ptr) else {
        stop_all(&mut st);
        st.car = None;
        return;
    };
    // The smoke is now the game's own, drawn bigger (the app's `wheel_smoke` hook reads `level`): the effects
    // spawned here came out in the wrong places (2026-12-07). Kept off, anything left is stopped.
    if level == 0 || !SPAWNED {
        if st.loops.iter().any(Option::is_some) || !st.lingering.is_empty() {
            stop_all(&mut st);
        }
        return;
    }
    if !loaded(WHEEL_CORE) || (level >= 2 && !loaded(SCR_GENERIC)) {
        return;
    }
    if st.car != Some(v) {
        stop_all(&mut st);
        st.car = Some(v);
        for (k, bone) in BONES.iter().enumerate() {
            st.bones[k] = call(GET_ENTITY_BONE_INDEX_BY_NAME, &[v.0[0], v.0[1], u64::from(*bone)]).map_or(-1, |r| r[0] as i32);
        }
        tracing::info!(bones = ?st.bones, "horizon smoke: the car's wheel bones");
    }
    let Some((front, rear)) = axle_slip(ptr) else { return };
    {
        static LOGGED: Mutex<Option<Instant>> = Mutex::new(None);
        let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
        if (front > 1.0 || rear > 1.0) && logged.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(2)) {
            *logged = Some(now);
            tracing::info!(front, rear, level, loops = st.loops.iter().filter(|l| l.is_some()).count(), lingering = st.lingering.len(), "horizon smoke: slipping");
        }
    }
    let amount = |s: f32| ((s - 1.0) / 2.0).clamp(0.0, 1.0);
    // Kept close to the stock size: bigger ones swallowed the whole car at once (2026-12-07).
    let size = [1.0, 1.4, 1.8, 2.3][level as usize];
    let mut most = 0f32;
    for k in 0..4 {
        let a = amount(if k < 2 { front } else { rear });
        most = most.max(a);
        let bone = st.bones[k];
        if bone < 0 {
            continue;
        }
        match st.loops[k] {
            Some((h, last)) => {
                if a > 0.05 {
                    st.loops[k] = Some((h, now));
                    let _ = call(SET_PARTICLE_FX_LOOPED_EVOLUTION, &[int(h), u64::from(EVO_SLIP), f(a), flag(false)]);
                    let _ = call(SET_PARTICLE_FX_LOOPED_SCALE, &[int(h), f(size * (0.8 + 0.6 * a))]);
                } else if now.duration_since(last) > Duration::from_millis(300) {
                    stop(h);
                    st.loops[k] = None;
                }
            }
            None if a > 0.05 => {
                let _ = call(USE_PARTICLE_FX_ASSET, &[u64::from(WHEEL_CORE)]);
                let cells = [u64::from(BURNOUT), v.0[0], v.0[1], int(bone), 0, 0, 0, 0, f(size), 0, 0, 0, 0, 0];
                if let Ok(r) = call(START_PTFX_LOOPED_ON_BONE, &cells) {
                    let h = r[0] as i32;
                    if h > 0 {
                        for evo in EVO_ONE {
                            let _ = call(SET_PARTICLE_FX_LOOPED_EVOLUTION, &[int(h), u64::from(evo), f(1.0), flag(false)]);
                        }
                        st.loops[k] = Some((h, now));
                    }
                }
            }
            None => {}
        }
    }
    // The lingering smoke, dropped at the slipping wheels' feet.
    // Once the tyres have spun half a second; at four to six clouds a second it filled the screen at once,
    // at one a second it was hardly more than stock (2026-12-07).
    let every = Duration::from_millis(if level >= 3 { 300 } else { 450 });
    let most_kept = if level >= 3 { 18 } else { 12 };
    if most > 0.3 {
        st.spinning.get_or_insert(now);
    } else {
        st.spinning = None;
    }
    let spun = st.spinning.is_some_and(|t| now.duration_since(t) >= Duration::from_millis(500));
    if level >= 2 && spun && st.dropped.is_none_or(|t| now.duration_since(t) >= every) {
        st.dropped = Some(now);
        let k = if amount(rear) >= amount(front) { 2 + (st.lingering.len() % 2) } else { st.lingering.len() % 2 };
        let bone = st.bones[k];
        if bone >= 0
            && let Ok(p) = call(GET_WORLD_POSITION_OF_ENTITY_BONE, &[v.0[0], v.0[1], int(bone)])
        {
            let (x, y, z) = (f32::from_bits(p[0] as u32), f32::from_bits((p[0] >> 32) as u32), f32::from_bits(p[1] as u32));
            if x.is_finite() && y.is_finite() && z.is_finite() {
                if st.lingering.len() >= most_kept {
                    let (h, _) = st.lingering.remove(0);
                    stop(h);
                }
                let _ = call(USE_PARTICLE_FX_ASSET, &[u64::from(SCR_GENERIC)]);
                let pos = super::vector(x, y, z - 0.2);
                let scale = [0.0, 0.0, 1.4, 2.0][level as usize] * (0.6 + 0.4 * most);
                let cells = [u64::from(LINGERING), pos[0], pos[1], 0, 0, f(scale), 0, 0, 0, 0, 0];
                if let Ok(r) = call(START_PTFX_LOOPED_AT_COORD, &cells)
                    && r[0] as i32 > 0
                {
                    st.lingering.push((r[0] as i32, now));
                }
            }
        }
    }
}
