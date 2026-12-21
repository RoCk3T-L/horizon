//! Ghosting traffic for the drift missions: the vehicles near the player's car drawn see-through, with no
//! collision against it. The vehicles come from the game's vehicle pool (read only: storage, element size,
//! count, the slots' flags; each one's position packed by 32 m sector at +0x70), as Menyoo (MIT) finds them;
//! each one's script handle from the game's own function (mode 2), then the entity natives on it.
//! (GET_CLOSEST_VEHICLE faulted with the natives' lock held and broke the game: 2026-12-06.)

use std::sync::atomic::Ordering;

use super::{
    BASE, Entity, RESET_ENTITY_ALPHA, SET_ENTITY_ALPHA, SET_ENTITY_NO_COLLISION_ENTITY, call, flag, guarded3, int,
    readable,
};

const VEHICLE_POOL: usize = 0xabb_e8c8;
const SCRIPT_HANDLE_FOR_ENTITY: usize = 0x2a_6520;
const RADIUS: f32 = 70.0;
const ALPHA: i32 = 90;
const MOST: usize = 32;

fn rd<T: Copy>(at: u64) -> Option<T> {
    // SAFETY: checked readable for its size first.
    readable(at, std::mem::size_of::<T>()).then(|| unsafe { (at as *const T).read_unaligned() })
}

fn base() -> u64 {
    BASE.load(Ordering::Relaxed) as u64
}

/// The vehicles of the pool within `RADIUS` of (x, y, z), nearest first, but `mine`.
fn near(x: f32, y: f32, z: f32, mine: u64) -> Vec<u64> {
    let Some(pool) = rd::<u64>(base() + VEHICLE_POOL as u64).filter(|&p| p > 0x10000) else { return Vec::new() };
    let (Some(storage), Some(size), Some(count), Some(flags)) =
        (rd::<u64>(pool), rd::<u32>(pool + 0x08), rd::<u32>(pool + 0x0c), rd::<u64>(pool + 0x28))
    else {
        return Vec::new();
    };
    if storage < 0x10000 || flags < 0x10000 || !(64..=32_768).contains(&size) || count == 0 || count > 32_768 {
        return Vec::new();
    }
    let mask = rd::<u32>(pool + 0x30).unwrap_or(0);
    let mut hits = Vec::new();
    for i in 0..u64::from(count) {
        let Some(fl) = rd::<u32>(flags + i * 4) else { break };
        if (mask != 0 && fl & mask != mask) || (mask == 0 && fl == 0) {
            continue;
        }
        let ent = storage + i * u64::from(size);
        if ent == mine || rd::<u64>(ent).is_none_or(|vt| vt < 0x10000) {
            continue;
        }
        let Some(raw) = rd::<[u32; 4]>(ent + 0x70) else { continue };
        let sx = (raw[3] & 0xffff) as u16 as i16;
        let sy = (raw[3] >> 16) as u16 as i16;
        let p = [f32::from_bits(raw[0]) + f32::from(sx) * 32.0, f32::from_bits(raw[1]) + f32::from(sy) * 32.0, f32::from_bits(raw[2])];
        if !p.iter().all(|v| v.is_finite()) {
            continue;
        }
        let d2 = (p[0] - x).powi(2) + (p[1] - y).powi(2) + (p[2] - z).powi(2);
        if d2 <= RADIUS * RADIUS {
            hits.push((d2, ent));
        }
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    hits.into_iter().take(MOST).map(|h| h.1).collect()
}

fn handle_of(ent: u64) -> Option<Entity> {
    let mut h = Box::new([0u64; 2]);
    // SAFETY: the game's function (entity, handle out, mode 2), under the guard; `h` lives across the call.
    unsafe { guarded3(base() as usize + SCRIPT_HANDLE_FOR_ENTITY, ent as usize, h.as_mut_ptr() as usize, 2) }.ok()?;
    let e = Entity(*h);
    e.valid().then_some(e)
}

/// The ghosted vehicles: (object, script handle).
#[derive(Default)]
pub(super) struct Ghosts {
    held: Vec<(u64, Entity)>,
    looked: Option<std::time::Instant>,
}

impl Ghosts {
    /// Once a frame while a run lasts: new vehicles near (looked for twice a second) made ghosts, and every
    /// one held kept from colliding with the player's car this frame.
    pub(super) fn tick(&mut self, mine: Entity, mine_ptr: u64, at: (f32, f32, f32)) {
        if self.looked.is_none_or(|t| t.elapsed().as_millis() >= 500) {
            self.looked = Some(std::time::Instant::now());
            let found = near(at.0, at.1, at.2, mine_ptr);
            for &ent in &found {
                if self.held.iter().any(|h| h.0 == ent) || self.held.len() >= MOST {
                    continue;
                }
                if let Some(h) = handle_of(ent) {
                    let _ = call(SET_ENTITY_ALPHA, &[h.0[0], h.0[1], int(ALPHA), flag(false)]);
                    self.held.push((ent, h));
                }
            }
            // Gone from the pool, or far: let go.
            self.held.retain(|(ent, h)| {
                let keep = found.contains(ent);
                if !keep {
                    let _ = call(RESET_ENTITY_ALPHA, &[h.0[0], h.0[1]]);
                }
                keep
            });
        }
        for (_, h) in &self.held {
            let _ = call(SET_ENTITY_NO_COLLISION_ENTITY, &[h.0[0], h.0[1], mine.0[0], mine.0[1], flag(true)]);
            let _ = call(SET_ENTITY_NO_COLLISION_ENTITY, &[mine.0[0], mine.0[1], h.0[0], h.0[1], flag(true)]);
        }
    }

    /// The run is over: everything back as it was.
    pub(super) fn clear(&mut self) {
        for (_, h) in self.held.drain(..) {
            let _ = call(RESET_ENTITY_ALPHA, &[h.0[0], h.0[1]]);
        }
    }
}
