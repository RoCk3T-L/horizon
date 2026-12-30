//! The speed the speedometer shows: the game's own `GET_ENTITY_SPEED`, with the speed measured from
//! how far the vehicle moved over the last half second as a fallback when the game's value reads 0
//! or garbage while the car is plainly moving (as Kerosene's speedometer does). It also writes one
//! averaged comparison per vehicle to the log, so a broken speed native shows up at once.

use std::sync::Mutex;

#[cfg(feature = "debug")]
use std::sync::atomic::Ordering;

#[cfg(feature = "debug")]
use super::MODEL;
use super::{call, int, Entity, GET_WORLD_POSITION_OF_ENTITY_BONE};

/// The window the measured speed is taken over.
const WINDOW_MS: i64 = 500;
const MAX_SANE_MPS: f32 = 500.0;
/// A jump faster than this between two looks is a teleport, not driving: the window starts over.
const TELEPORT_MPS: f32 = 250.0;
/// How long the game's value may read 0 while the car moves before the measured speed takes over.
const SWITCH_AFTER_MS: i64 = 1000;
/// The averaged comparison is taken over this much driving above [`CHECK_MIN_MPS`].
#[cfg(feature = "debug")]
const CHECK_SECS: f32 = 3.0;
#[cfg(feature = "debug")]
const CHECK_MIN_MPS: f32 = 8.0;

#[derive(Clone, Copy)]
struct Sample {
    at: i64,
    x: f32,
    y: f32,
    z: f32,
    /// The game's speed for this sample, -1 when it was unusable.
    speed: f32,
}

struct State {
    vehicle: [u64; 2],
    samples: Vec<Sample>,
    #[cfg(feature = "debug")]
    last_at: i64,
    bad_since: i64,
    from_position: bool,
    #[cfg(feature = "debug")]
    logged_fallback: bool,
    #[cfg(feature = "debug")]
    check_sum_game: f32,
    #[cfg(feature = "debug")]
    check_sum_position: f32,
    #[cfg(feature = "debug")]
    check_secs: f32,
    #[cfg(feature = "debug")]
    logged_check: bool,
}

impl State {
    fn new(v: Entity) -> State {
        State {
            vehicle: v.0,
            samples: Vec::with_capacity(16),
            #[cfg(feature = "debug")]
            last_at: i64::MIN,
            bad_since: i64::MIN,
            from_position: false,
            #[cfg(feature = "debug")]
            logged_fallback: false,
            #[cfg(feature = "debug")]
            check_sum_game: 0.0,
            #[cfg(feature = "debug")]
            check_sum_position: 0.0,
            #[cfg(feature = "debug")]
            check_secs: 0.0,
            #[cfg(feature = "debug")]
            logged_check: false,
        }
    }
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// The speed to show for this look: `raw` is the game's `GET_ENTITY_SPEED` in m/s, `now_ms` the
/// script tick's wall clock. Returns the game's value, or the measured one once the game's has been
/// unusable for a second while the vehicle moves.
pub(super) fn tick(v: Entity, raw: f32, now_ms: i64) -> f32 {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref().is_none_or(|st| st.vehicle != v.0) {
        *guard = Some(State::new(v));
    }
    let st = guard.as_mut().expect("just filled");
    #[cfg(feature = "debug")]
    let dt = if st.last_at == i64::MIN {
        0.0
    } else {
        (now_ms - st.last_at).clamp(0, 1000) as f32 / 1000.0
    };
    #[cfg(feature = "debug")]
    {
        st.last_at = now_ms;
    }

    let usable = raw.is_finite() && (0.0..MAX_SANE_MPS).contains(&raw);
    let game = if usable { raw } else { -1.0 };

    let mut measured = -1.0f32;
    let mut game_avg = -1.0f32;
    if let Some((x, y, z)) = position(v) {
        if let Some(prev) = st.samples.last() {
            let elapsed = (now_ms - prev.at).max(1) as f32 / 1000.0;
            let moved = ((x - prev.x).powi(2) + (y - prev.y).powi(2) + (z - prev.z).powi(2)).sqrt();
            if moved / elapsed > TELEPORT_MPS {
                st.samples.clear();
            }
        }
        st.samples.push(Sample { at: now_ms, x, y, z, speed: game });
        while st.samples.len() > 2 && now_ms - st.samples[0].at >= WINDOW_MS {
            st.samples.remove(0);
        }
        let first = st.samples[0];
        let span_ms = now_ms - first.at;
        if st.samples.len() >= 2 && span_ms >= WINDOW_MS * 6 / 10 {
            let span = span_ms as f32 / 1000.0;
            let moved = ((x - first.x).powi(2) + (y - first.y).powi(2) + (z - first.z).powi(2)).sqrt();
            measured = moved / span;
            let mut sum = 0.0f32;
            let mut n = 0u32;
            for s in &st.samples {
                if s.speed >= 0.0 {
                    sum += s.speed;
                    n += 1;
                }
            }
            game_avg = if n > 0 { sum / n as f32 } else { -1.0 };
        }
    }

    let bad = !usable || (raw < 0.5 && measured > 3.0);
    if bad {
        if st.bad_since == i64::MIN {
            st.bad_since = now_ms;
        }
        if now_ms - st.bad_since > SWITCH_AFTER_MS {
            st.from_position = true;
        }
    } else {
        st.bad_since = i64::MIN;
        st.from_position = false;
    }
    #[cfg(feature = "debug")]
    {
        if st.from_position && !st.logged_fallback {
            st.logged_fallback = true;
            tracing::info!(
                model = format!("{:#018x}", MODEL.load(Ordering::Relaxed)),
                game_speed_mps = raw,
                measured_mps = measured,
                "speedometer: the game's speed is unusable while the vehicle moves; showing the measured speed"
            );
        }
        if !st.logged_check && !st.from_position && measured > CHECK_MIN_MPS && game_avg > CHECK_MIN_MPS && dt > 0.0 {
            st.check_sum_game += game_avg * dt;
            st.check_sum_position += measured * dt;
            st.check_secs += dt;
            if st.check_secs >= CHECK_SECS {
                st.logged_check = true;
                let game = st.check_sum_game / st.check_secs;
                let moved = st.check_sum_position / st.check_secs;
                tracing::info!(
                    model = format!("{:#018x}", MODEL.load(Ordering::Relaxed)),
                    game_speed_mps = game,
                    measured_mps = moved,
                    ratio = if moved > 0.0 { game / moved } else { 0.0 },
                    "speedometer check: the game's speed against the speed measured from the vehicle's position"
                );
            }
        }
    }
    #[cfg(not(feature = "debug"))]
    let _ = (raw, game_avg);
    if st.from_position {
        measured.max(0.0)
    } else if usable {
        raw
    } else {
        0.0
    }
}

/// The vehicle's world position: bone -1 (the entity itself), or its root bone when that gives nothing.
fn position(v: Entity) -> Option<(f32, f32, f32)> {
    for bone in [-1, 0] {
        if let Ok(p) = call(GET_WORLD_POSITION_OF_ENTITY_BONE, &[v.0[0], v.0[1], int(bone)]) {
            let (x, y, z) = (f32::from_bits(p[0] as u32), f32::from_bits((p[0] >> 32) as u32), f32::from_bits(p[1] as u32));
            if x.is_finite() && y.is_finite() && z.is_finite() && (x != 0.0 || y != 0.0 || z != 0.0) {
                return Some((x, y, z));
            }
        }
    }
    None
}

/// Out of the car: the next vehicle starts its sampling and its one check anew.
pub(super) fn leave() {
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}
