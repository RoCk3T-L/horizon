//! Drift missions: routes on the map (a mission blip at each start, `drift_routes`), started with F12 at
//! the start, scored like a racing game's drift zones. Runs in the game's script tick with the vehicle menu's
//! hook, once a game frame.
//!
//! While a run lasts no traffic is made (the density natives, every frame), and the vehicles already there
//! are ghosted (`super::ghost`: see-through, no collision with the player's car).
//!
//! Scoring (no points for a burnout or a spin): the car must be moving over the ground (its position, not its
//! wheels) at any speed, with its nose 12 to 80 degrees off the way it moves, for 0.4 s, before a drift
//! counts. While it lasts, points come at speed x angle, and its multiplier grows every 1.5 s (to x5). It is
//! banked once the car has run straight for 1 s; a hit (a quarter of the speed gone in a tenth of a second)
//! or a spin (past 110 degrees) loses it. 35 m off the route for 5 s ends the run.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::drift_routes::{ROUTES, Route};
use super::{
    BLIP_ADD_FOR_COORDS, DOES_BLIP_EXIST, Entity, GET_ENTITY_SPEED_VECTOR, GET_FRAME_COUNT, SET_ENTITY_HEADING,
    SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME,
    SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, Step, call, coords, f, flag, freeze, ground_z, int, int_result,
    my_vehicle, teleport, vector,
};

/// `blip_style_mission` (joaat).
const BLIP_MISSION: u32 = 0x63b8_3205;
/// Blips are put down this long after the hook first ticks (the world loaded), and checked this often.
const BLIPS_AFTER: Duration = Duration::from_secs(15);
const BLIPS_EVERY: Duration = Duration::from_secs(5);
const NEAR_START: f32 = 12.0;
const LOOK_EVERY: Duration = Duration::from_millis(250);
const OFF_ROUTE: f32 = 35.0;
const OFF_ROUTE_FOR: Duration = Duration::from_secs(5);
const FINISH_WITHIN: f32 = 15.0;
/// No speed asked of a drift: only enough motion that the slip angle means something (below it the
/// velocity's direction is noise). A burnout scores nothing because the body hardly moves (points are body
/// speed x angle) or, rolling, moves straight (no angle); wheel spin is never read.
const MOVING: f32 = 1.5;
/// A hit is only looked for above this speed; a spin only above `SPIN_FROM`.
const HIT_FROM: f32 = 6.0;
const SPIN_FROM: f32 = 3.0;
const MIN_ANGLE: f32 = 12.0;
const MAX_ANGLE: f32 = 80.0;
const SPIN_ANGLE: f32 = 110.0;
const SAMPLE: Duration = Duration::from_millis(45);
const HOLD_TO_COUNT: Duration = Duration::from_millis(400);
const STRAIGHT_TO_BANK: Duration = Duration::from_secs(1);
const CHAIN_STEP: Duration = Duration::from_millis(1500);
const COUNTDOWN: Duration = Duration::from_secs(3);
const SHOW_RESULT: Duration = Duration::from_secs(10);

/// What the HUD shows (`larp_hle::drift_hud` draws it).
#[derive(Clone, Debug, PartialEq)]
pub enum Hud {
    /// At a mission's start, not running: its name, length (m) and the best score kept.
    Prompt { name: &'static str, metres: u32, best: Option<u32> },
    Countdown { name: &'static str, left: u32 },
    Running {
        name: &'static str,
        score: u32,
        seconds: u32,
        /// Along the route, 0 to 1.
        progress: f32,
        off_route: bool,
        /// A drift under way: its points, multiplier, and how far toward the next multiplier (0 to 1).
        drift: Option<(u32, u32, f32)>,
        /// The last drift banked or lost, while it is still shown: points (banked) or none (lost), and how
        /// long ago in seconds.
        last: Option<(Option<u32>, f32)>,
    },
    Result { name: &'static str, why: &'static str, finished: bool, score: u32, best_drift: u32, seconds: u32, record: bool },
}

enum Phase {
    Free,
    Countdown { mission: usize, vehicle: Entity, until: Instant },
    Running(Box<Run>),
    Done { until: Instant, hud: Hud },
}

struct Run {
    mission: usize,
    vehicle: Entity,
    began: Instant,
    /// The route point reached (index), and since when the car has been off the route.
    reached: usize,
    off_since: Option<Instant>,
    score: f32,
    best: u32,
    drift: Drift,
    /// The last drift's end: banked points (none: lost) and when.
    ended: Option<(Option<u32>, Instant)>,
    logged: Option<Instant>,
    /// The last sample: when, where, the speed over the ground then.
    last: Option<(Instant, f32, f32, f32)>,
}

#[derive(Default)]
struct Drift {
    angled_since: Option<Instant>,
    straight_since: Option<Instant>,
    counting: bool,
    since: Option<Instant>,
    points: f32,
}

struct State {
    started: Instant,
    blips: Vec<Option<i32>>,
    blips_checked: Option<Instant>,
    phase: Phase,
    last_look: Option<Instant>,
    frame: i64,
    ghosts: super::ghost::Ghosts,
    /// The player's car's object while a run lasts (for the ghosts to leave out).
    mine: Option<(Entity, u64)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static HUD: Mutex<Option<Hud>> = Mutex::new(None);
/// F12 pressed (larp_hle's input sets it; taken here).
static KEY: AtomicBool = AtomicBool::new(false);

fn set_hud(h: Option<Hud>) {
    if let Ok(mut hud) = HUD.lock() {
        *hud = h;
    }
}

/// The best scores kept (`<LARP_DATA_DIR>/drift/best.txt`, a line `name=score` each).
fn best_file() -> Option<std::path::PathBuf> {
    Some(std::path::Path::new(&std::env::var_os("LARP_DATA_DIR")?).join("drift").join("best.txt"))
}

fn best_of(name: &str) -> Option<u32> {
    let text = std::fs::read_to_string(best_file()?).ok()?;
    text.lines().find_map(|l| l.strip_prefix(name)?.strip_prefix('=')?.trim().parse().ok())
}

fn keep_best(name: &str, score: u32) {
    let Some(path) = best_file() else { return };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = text.lines().filter(|l| !l.starts_with(&format!("{name}="))).map(str::to_owned).collect();
    lines.push(format!("{name}={score}"));
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, lines.join("\n") + "\n") {
        tracing::warn!(error = %e, "drift: the best score was not kept");
    }
}

fn route_metres(r: &Route) -> u32 {
    r.points.windows(2).map(|w| dist((w[0][0], w[0][1]), w[1])).sum::<f32>() as u32
}

fn dist(a: (f32, f32), b: [f32; 3]) -> f32 {
    let (dx, dy) = (a.0 - b[0], a.1 - b[1]);
    (dx * dx + dy * dy).sqrt()
}

/// The game's heading (degrees, 0 north, counter-clockwise) from `a` to `b`.
fn heading_to(a: [f32; 3], b: [f32; 3]) -> f32 {
    (-(b[0] - a[0])).atan2(b[1] - a[1]).to_degrees()
}

fn route(i: usize) -> &'static Route {
    &ROUTES[i]
}

/// One look from the vehicle menu's idle tick; works once a game frame.
/// The drift missions are off unless `LARP_DRIFT=1` (not released yet).
fn enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_DRIFT").is_ok_and(|v| v.trim() == "1"))
}

pub(super) fn tick() {
    if ROUTES.is_empty() || !enabled() {
        return;
    }
    let Ok(mut guard) = STATE.try_lock() else { return };
    let now = Instant::now();
    let st = guard.get_or_insert_with(|| State {
        started: now,
        blips: vec![None; ROUTES.len()],
        blips_checked: None,
        phase: Phase::Free,
        last_look: None,
        frame: -1,
        ghosts: Default::default(),
        mine: None,
    });
    let Ok(frame) = int_result(GET_FRAME_COUNT) else { return };
    if frame == st.frame {
        return;
    }
    st.frame = frame;
    blips(st, now);
    let pressed = KEY.swap(false, Ordering::Relaxed);
    if let Err(e) = step(st, pressed, now) {
        tracing::warn!(error = %e, "drift: a step failed");
        if let Phase::Countdown { vehicle, .. } = st.phase {
            let _ = freeze(vehicle, false);
        }
        st.ghosts.clear();
            st.phase = Phase::Free;
        set_hud(None);
    }
}

/// The mission blips: put down once the world has loaded, and again if the game took them away.
fn blips(st: &mut State, now: Instant) {
    if now.duration_since(st.started) < BLIPS_AFTER || st.blips_checked.is_some_and(|t| now.duration_since(t) < BLIPS_EVERY) {
        return;
    }
    st.blips_checked = Some(now);
    for (i, slot) in st.blips.iter_mut().enumerate() {
        if let Some(b) = *slot {
            if call(DOES_BLIP_EXIST, &[int(b)]).is_ok_and(|r| r[0] & 0xff != 0) {
                continue;
            }
            tracing::info!(name = route(i).name, "drift: the blip went away; again");
        }
        let p = route(i).points[0];
        let v = vector(p[0], p[1], p[2]);
        *slot = match call(BLIP_ADD_FOR_COORDS, &[u64::from(BLIP_MISSION), v[0], v[1]]) {
            Ok(r) if r[0] as i32 != 0 => {
                tracing::info!(name = route(i).name, blip = r[0] as i32, "drift: blip at the start");
                Some(r[0] as i32)
            }
            Ok(_) => None,
            Err(e) => {
                tracing::warn!(name = route(i).name, error = %e, "drift: no blip");
                None
            }
        };
    }
}

fn step(st: &mut State, pressed: bool, now: Instant) -> Step<()> {
    match std::mem::replace(&mut st.phase, Phase::Free) {
        Phase::Free => {
            if st.last_look.is_some_and(|t| now.duration_since(t) < LOOK_EVERY) && !pressed {
                return Ok(());
            }
            st.last_look = Some(now);
            let Some(v) = my_vehicle()? else {
                set_hud(None);
                return Ok(());
            };
            let (x, y, _) = coords(v)?;
            let near = ROUTES.iter().position(|m| dist((x, y), m.points[0]) < NEAR_START);
            match near {
                Some(i) if pressed => {
                    let m = route(i);
                    let (a, b) = (m.points[0], m.points[1]);
                    let z = ground_z(a[0], a[1]).ok().flatten().filter(|g| (g - a[2]).abs() < 6.0).map_or(a[2] + 0.6, |g| g + 0.4);
                    teleport(v, a[0], a[1], z)?;
                    call(SET_ENTITY_HEADING, &[v.0[0], v.0[1], f(heading_to(a, b))])?;
                    freeze(v, true)?;
                    tracing::info!(name = m.name, "drift: countdown");
                    st.phase = Phase::Countdown { mission: i, vehicle: v, until: now + COUNTDOWN };
                }
                Some(i) => {
                    let r = route(i);
                    set_hud(Some(Hud::Prompt { name: r.name, metres: route_metres(r), best: best_of(r.name) }))
                }
                None => set_hud(None),
            }
        }
        Phase::Countdown { mission, vehicle, until } => {
            no_traffic();
            ghost(st, vehicle);
            if now >= until {
                freeze(vehicle, false)?;
                st.phase = Phase::Running(Box::new(Run {
                    mission,
                    vehicle,
                    began: now,
                    reached: 0,
                    off_since: None,
                    score: 0.0,
                    best: 0,
                    drift: Drift::default(),
                    ended: None,
                    logged: None,
                    last: None,
                }));
                set_hud(Some(Hud::Countdown { name: route(mission).name, left: 0 }));
                tracing::info!(name = route(mission).name, "drift: go");
            } else {
                let left = (until - now).as_secs_f32().ceil() as u32;
                set_hud(Some(Hud::Countdown { name: route(mission).name, left }));
                st.phase = Phase::Countdown { mission, vehicle, until };
            }
        }
        Phase::Running(mut run) => {
            no_traffic();
            ghost(st, run.vehicle);
            if pressed {
                return finish(st, *run, now, "Ended");
            }
            // Four times a second, that the player is still in the car.
            if st.last_look.is_none_or(|t| now.duration_since(t) >= LOOK_EVERY) {
                st.last_look = Some(now);
                if my_vehicle()? != Some(run.vehicle) {
                    return finish(st, *run, now, "Left the car");
                }
            }
            let v = run.vehicle;
            let (x, y, _) = coords(v)?;
            let m = route(run.mission);
            // Progress: the nearest route point at or ahead of the one reached (a window, so a road that
            // turns back on itself does not skip ahead).
            let (best, gap) = (run.reached..(run.reached + 25).min(m.points.len()))
                .map(|i| (i, dist((x, y), m.points[i])))
                .fold((run.reached, f32::MAX), |acc, it| if it.1 < acc.1 { it } else { acc });
            run.reached = best;
            if gap > OFF_ROUTE {
                let since = *run.off_since.get_or_insert(now);
                if now.duration_since(since) > OFF_ROUTE_FOR {
                    return finish(st, *run, now, "Off the route");
                }
            } else {
                run.off_since = None;
            }
            let last = m.points.len() - 1;
            if run.reached + 3 >= last && dist((x, y), m.points[last]) < FINISH_WITHIN {
                return finish(st, *run, now, "Finished");
            }
            // The car body's velocity in its own frame (x to its right, y ahead): how it moves over the
            // ground, whatever its wheels do.
            let r = call(GET_ENTITY_SPEED_VECTOR, &[v.0[0], v.0[1], flag(true)])?;
            let (side, ahead) = (f32::from_bits(r[0] as u32), f32::from_bits((r[0] >> 32) as u32));
            score(&mut run, side, ahead, now);
            // Once a second, what the scoring sees (to tune it from a run's log).
            if run.logged.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
                run.logged = Some(now);
                tracing::info!(side, ahead, angle = slip_angle(side, ahead), counting = run.drift.counting, points = run.drift.points as u32, "drift: sample");
            }
            let drift = run.drift.counting.then(|| {
                let into = run.drift.since.map_or(0.0, |s| now.duration_since(s).as_secs_f32() / CHAIN_STEP.as_secs_f32());
                let m = multiplier(&run.drift, now);
                (run.drift.points as u32, m, if m >= 5 { 1.0 } else { into.fract() })
            });
            let shown_for = Duration::from_millis(1800);
            let last_drift =
                run.ended.filter(|e| now.duration_since(e.1) < shown_for).map(|e| (e.0, now.duration_since(e.1).as_secs_f32()));
            set_hud(Some(Hud::Running {
                name: m.name,
                score: run.score as u32,
                seconds: now.duration_since(run.began).as_secs() as u32,
                progress: run.reached as f32 / last.max(1) as f32,
                off_route: run.off_since.is_some(),
                drift,
                last: last_drift,
            }));
            st.phase = Phase::Running(run);
        }
        Phase::Done { until, hud } => {
            if now < until {
                set_hud(Some(hud.clone()));
                st.phase = Phase::Done { until, hud };
            } else {
                set_hud(None);
            }
        }
    }
    Ok(())
}

fn finish(st: &mut State, mut run: Run, now: Instant, why: &'static str) -> Step<()> {
    st.ghosts.clear();
    st.mine = None;
    // A drift under way is banked at the finish, lost otherwise.
    let finished = why == "Finished";
    if finished && run.drift.counting {
        let banked = run.drift.points * multiplier(&run.drift, now) as f32;
        run.score += banked;
        run.best = run.best.max(banked as u32);
    }
    let name = route(run.mission).name;
    let took = now.duration_since(run.began);
    let score = run.score as u32;
    // Only a finished run sets a record.
    let record = finished && score > 0 && best_of(name).is_none_or(|b| score > b);
    if record {
        keep_best(name, score);
    }
    tracing::info!(name, why, score, best = run.best, seconds = took.as_secs(), record, "drift: run over");
    let hud = Hud::Result { name, why, finished, score, best_drift: run.best, seconds: took.as_secs() as u32, record };
    set_hud(Some(hud.clone()));
    st.phase = Phase::Done { until: now + SHOW_RESULT, hud };
    st.last_look = None;
    Ok(())
}

/// Ghosts the traffic near the player's car (`super::ghost`).
fn ghost(st: &mut State, v: Entity) {
    if st.mine.is_none_or(|m| m.0 != v) {
        st.mine = super::handling::vehicle_ptr(v).map(|p| (v, p));
    }
    let Some((_, ptr)) = st.mine else { return };
    if let Ok(at) = coords(v) {
        st.ghosts.tick(v, ptr, at);
    }
}

fn no_traffic() {
    let _ = call(SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, &[f(0.0)]);
    let _ = call(SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, &[f(0.0)]);
    let _ = call(SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME, &[f(0.0)]);
}

fn multiplier(d: &Drift, now: Instant) -> u32 {
    d.since.map_or(1, |s| (1 + (now.duration_since(s).as_millis() / CHAIN_STEP.as_millis()) as u32).min(5))
}

/// The slip angle (degrees) from the car body's velocity in its own frame: 0 straight ahead, 90 sideways,
/// 180 backwards.
fn slip_angle(side: f32, ahead: f32) -> f32 {
    if side.hypot(ahead) < 1.0 {
        return 0.0;
    }
    side.abs().atan2(ahead).to_degrees()
}

/// The drift scoring, from the car body's velocity in its own frame.
fn score(run: &mut Run, side: f32, ahead: f32, now: Instant) {
    let Some((t0, _, _, speed0)) = run.last else {
        run.last = Some((now, 0.0, 0.0, side.hypot(ahead)));
        return;
    };
    let dt = now.duration_since(t0);
    if dt < SAMPLE {
        return;
    }
    let secs = dt.as_secs_f32().min(0.25);
    let speed = side.hypot(ahead);
    run.last = Some((now, 0.0, 0.0, speed));
    // A hit: a quarter of the speed gone in one sample (braking hard loses about a twentieth).
    let hit = speed0 > HIT_FROM && speed < speed0 * 0.75 && dt < Duration::from_millis(200);
    let angle = slip_angle(side, ahead);
    let d = &mut run.drift;
    if hit || (speed >= SPIN_FROM && angle > SPIN_ANGLE) {
        if d.counting {
            tracing::info!(points = d.points as u32, why = if hit { "hit" } else { "spin" }, "drift: lost");
        }
        let lost = d.counting;
        *d = Drift::default();
        if lost {
            run.ended = Some((None, now));
        }
        return;
    }
    let angled = speed >= MOVING && (MIN_ANGLE..=MAX_ANGLE).contains(&angle);
    if angled {
        d.straight_since = None;
        let since = *d.angled_since.get_or_insert(now);
        if !d.counting && now.duration_since(since) >= HOLD_TO_COUNT {
            d.counting = true;
            d.since = Some(now);
        }
        if d.counting {
            d.points += speed * angle * secs;
        }
    } else {
        d.angled_since = None;
        if d.counting {
            let straight = *d.straight_since.get_or_insert(now);
            if now.duration_since(straight) >= STRAIGHT_TO_BANK {
                let m = multiplier(d, now);
                let banked = d.points * m as f32;
                run.score += banked;
                run.best = run.best.max(banked as u32);
                tracing::info!(points = d.points as u32, multiplier = m, "drift: banked");
                *d = Drift::default();
                run.ended = Some((Some(banked as u32), now));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slip_angle_from_the_cars_frame() {
        assert!(slip_angle(0.0, 20.0) < 0.5);
        assert!((slip_angle(14.0, 14.0) - 45.0).abs() < 0.5);
        assert!((slip_angle(-14.0, 14.0) - 45.0).abs() < 0.5);
        assert!(slip_angle(0.0, -10.0) > 179.0);
        // Standing still (a burnout): none.
        assert_eq!(slip_angle(0.2, 0.1), 0.0);
    }

    #[test]
    fn heading_to_matches_the_game() {
        assert!((heading_to([0.0, 0.0, 0.0], [0.0, 10.0, 0.0])).abs() < 0.01);
        assert!((heading_to([0.0, 0.0, 0.0], [-10.0, 0.0, 0.0]) - 90.0).abs() < 0.01);
    }

    #[test]
    fn routes_are_dense() {
        for r in ROUTES {
            assert!(r.points.len() > 10);
            for w in r.points.windows(2) {
                assert!(dist((w[0][0], w[0][1]), w[1]) < 15.0, "{}", r.name);
            }
        }
    }
}
