//! HORIZON's tune for the car the player sits in, and the tunes saved per car model.
//!
//! The tune: engine power as a horsepower target (applied as the game's power multiplier, target over the
//! car's stock horsepower; when the stock is not known yet, a plain multiplier), and top speed added. Each
//! new car starts with its saved tune when there is one; every change is kept for that car's model.
//! Saved in `<LARP_DATA_DIR>/horizon/tunes.txt` (one line a model), with the named presets in
//! `presets.txt` and the global settings (language, speedometer, driver assists) in `settings.txt`.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::bench_route as game;
use crate::bench_route::handling::{self, Handling};
use crate::lang::{self, fill};

/// Horsepower: a step, the least as a share of stock, the most.
pub const HP_STEP: f32 = 25.0;
pub const HP_LEAST_SHARE: f32 = 0.5;
pub const HP_MOST: f32 = 3000.0;
/// Without a stock reading: multiplier steps.
pub const MULT_STEP: f32 = 0.25;
pub const MULT_MOST: f32 = 20.0;
/// Top speed added, mph: a step and the most.
pub const TOP_STEP: u32 = 10;
pub const TOP_MOST: u32 = 300;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Setup {
    /// Engine power asked, hp (None: stock).
    pub hp: Option<f32>,
    /// The multiplier used when the stock horsepower is not known.
    pub mult: f32,
    pub top_add: u32,
    /// Handling (experimental): multipliers of the car's own and set values.
    pub h: Handling,
    /// Stance: the game's part picked per kind (`stance::KINDS`), none stock.
    pub stance: [Option<u32>; 9],
    /// Free stance (camber, track).
    pub wheels: Wheels,
    /// dB added to the car's sounds.
    pub volume: f32,
    /// Another car's engine sound (its object hash), none: the car's own.
    pub engine: Option<u32>,
    /// A cammed idle: 0 off, 1 mild, 2 street, 3 race, 4 slow chug, 5 fast lope.
    pub cam: u32,
}

pub use crate::bench_route::wheels::Stance as Wheels;

pub const STOCK: Setup = Setup { hp: None, mult: 1.0, top_add: 0, h: handling::STOCK, stance: [None; 9], wheels: crate::bench_route::wheels::STOCK, volume: 0.0, engine: None, cam: 0 };

/// A named snapshot of a tune for one car model.
#[derive(Clone, Debug, PartialEq)]
struct Preset {
    name: String,
    setup: Setup,
}

/// What the preset list shows for one preset.
pub struct PresetInfo {
    pub name: String,
    /// The current tune is exactly this preset.
    pub loaded: bool,
}

/// The most presets one car model may keep, and the longest a preset name may be.
const PRESET_MAX: usize = 32;
pub const PRESET_NAME_MAX: usize = 24;

struct State {
    setup: Setup,
    /// The car (model key) the setup is for.
    car: Option<u64>,
    /// The setup the game has been told about (None: all of it still has to be, a car was entered).
    pushed: Option<Setup>,
    /// The global ABS bias last pushed with the handling (outer None: nothing pushed yet).
    pushed_abs: Option<Option<f32>>,
    saved: BTreeMap<u64, Setup>,
    /// Named presets per car model, in the order they were saved.
    presets: BTreeMap<u64, Vec<Preset>>,
    /// A change not yet written, and when it was made: a held slider changes the tune many times a
    /// second, and a file write at every step would put disk work in the menu's own path.
    dirty: bool,
    dirty_at: Option<Instant>,
    presets_dirty: bool,
    presets_dirty_at: Option<Instant>,
    settings_dirty: bool,
    settings_dirty_at: Option<Instant>,
}

/// How long the edits are left to settle before the tunes go to disk.
const SAVE_AFTER: Duration = Duration::from_millis(350);

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// A stance set migrated from the old merged height slot, waiting for the car to be known.
static PENDING_MIGRATED: Mutex<Option<[Option<u32>; 9]>> = Mutex::new(None);
/// The stock horsepower once it settled (bits; 0: not yet), published so the menu can read it without
/// taking the look's locks.
static KEPT_HP: AtomicU32 = AtomicU32::new(0);
/// The front share of ABS braking, shared by every car (None: each car's own).
static ABS_BIAS: Mutex<Option<f32>> = Mutex::new(None);

fn take_migrated_stance() -> Option<[Option<u32>; 9]> {
    let mut pending = PENDING_MIGRATED.lock().unwrap_or_else(|e| e.into_inner());
    crate::bench_route::stance::take_migrated().or_else(|| pending.take())
}

fn data_dir() -> Option<std::path::PathBuf> {
    if let Some(dir) = std::env::var_os("LARP_DATA_DIR").filter(|d| !d.is_empty()) {
        return Some(std::path::Path::new(&dir).join("horizon"));
    }
    // A mod has no data folder handed to it: keep the tunes in our own (with the log).
    Some(std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("horizon"))
}

fn path() -> Option<std::path::PathBuf> {
    data_dir().map(|d| d.join("tunes.txt"))
}

fn presets_path() -> Option<std::path::PathBuf> {
    data_dir().map(|d| d.join("presets.txt"))
}

fn settings_path() -> Option<std::path::PathBuf> {
    data_dir().map(|d| d.join("settings.txt"))
}

fn load() -> State {
    let mut st = State {
        setup: STOCK,
        car: None,
        pushed: None,
        pushed_abs: None,
        saved: BTreeMap::new(),
        presets: BTreeMap::new(),
        dirty: false,
        dirty_at: None,
        presets_dirty: false,
        presets_dirty_at: None,
        settings_dirty: false,
        settings_dirty_at: None,
    };
    let mut migrated_settings = false;
    let mut legacy_tunes = false;
    if let Some(text) = settings_path().and_then(|p| std::fs::read_to_string(p).ok()) {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            parse_setting_line(line, false);
        }
    } else if let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) {
        // First run of the split files: the global settings still sit at the head of tunes.txt.
        legacy_tunes = true;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if parse_setting_line(line, true) {
                migrated_settings = true;
            }
        }
    }
    let mut legacy_abs: Vec<f32> = Vec::new();
    if let Some(text) = path().and_then(|p| std::fs::read_to_string(p).ok()) {
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
            if let Some(rest) = line.strip_prefix("car ") {
                if legacy_tunes && let Some(v) = legacy_abs_bias(rest) {
                    // v1.1.x kept the ABS bias per car; it is one global setting now, so the value
                    // most saved cars shared is folded into it below.
                    legacy_abs.push(v);
                }
                let mut parts = rest.split_whitespace();
                let Some(model) = parts.next().and_then(parse_model) else { continue };
                let setup = parse_setup(&mut parts);
                st.saved.insert(model, setup);
            }
        }
    }
    if legacy_tunes && abs_bias().is_none() && !legacy_abs.is_empty() {
        store_abs_bias(Some(legacy_abs_bias_value(&legacy_abs)));
        migrated_settings = true;
    }
    load_presets(&mut st);
    if migrated_settings {
        // Keep the settings in their own file first: tunes.txt only drops the old lines once the
        // settings are safely written, so a failed write does not lose them.
        if write_settings() {
            write(&st);
        }
    }
    tracing::info!(
        cars = st.saved.len(),
        presets = st.presets.values().map(Vec::len).sum::<usize>(),
        "horizon: saved tunes read"
    );
    st
}

/// Applies one global settings line; true when the line is a setting. `legacy_tunes` reads the old
/// layout in tunes.txt, where the speedometer offsets were whole 1080-line units.
fn parse_setting_line(line: &str, legacy_tunes: bool) -> bool {
    if let Some(v) = line.strip_prefix("smoke=") {
        crate::bench_route::smoke::set_level(v.trim().parse().unwrap_or(0));
    } else if let Some(v) = line.strip_prefix("lang=") {
        // Written by the menu's Settings row; HORIZON_LANG still wins when it is set.
        if std::env::var_os("HORIZON_LANG").is_none()
            && let Some(l) = crate::lang::from_code(v.trim())
        {
            crate::lang::set(l);
        }
    } else if let Some(v) = line.strip_prefix("speedo=") {
        // Written by the menu's Settings row; a missing or unknown value stays Analogue.
        if let Some(style) = crate::speedo::Style::from_code(v.trim()) {
            crate::speedo::set_style(style);
        }
    } else if let Some(v) = line.strip_prefix("speedo_x=") {
        if legacy_tunes {
            if let Ok(x) = v.trim().parse::<i32>() {
                crate::speedo::set_offset_x(x);
            }
        } else if let Ok(x) = v.trim().parse::<f32>() {
            crate::speedo::set_offset_x_normalized(x);
        }
    } else if let Some(v) = line.strip_prefix("speedo_y=") {
        if legacy_tunes {
            if let Ok(y) = v.trim().parse::<i32>() {
                crate::speedo::set_offset_y(y);
            }
        } else if let Ok(y) = v.trim().parse::<f32>() {
            crate::speedo::set_offset_y_normalized(y);
        }
    } else if let Some(v) = line.strip_prefix("speedo_size=") {
        if let Ok(size) = v.trim().parse::<u32>() {
            crate::speedo::set_size_percent(size);
        }
    } else if let Some(v) = line.strip_prefix("tcr=") {
        crate::bench_route::assists::set_tcr_enabled(v.trim() == "1" || v.trim() == "true");
    } else if let Some(v) = line.strip_prefix("tcr_slip=") {
        if let Ok(n) = v.trim().parse::<u32>() {
            crate::bench_route::assists::set_tcr_slip_percent(n);
        }
    } else if let Some(v) = line.strip_prefix("tcr_cut=") {
        if let Ok(n) = v.trim().parse::<u32>() {
            crate::bench_route::assists::set_tcr_cut_percent(n);
        }
    } else if let Some(v) = line.strip_prefix("lc=") {
        crate::bench_route::assists::set_lc_enabled(v.trim() == "1" || v.trim() == "true");
    } else if let Some(v) = line.strip_prefix("lc_rpm=") {
        if let Ok(n) = v.trim().parse::<u32>() {
            crate::bench_route::assists::set_lc_rpm_percent(n);
        }
    } else if let Some(v) = line.strip_prefix("abs=") {
        crate::bench_route::assists::set_abs_enabled(v.trim() == "1" || v.trim() == "true");
    } else if let Some(v) = line.strip_prefix("abs_bias=") {
        match v.trim() {
            "-" | "" => store_abs_bias(None),
            s => {
                if let Ok(x) = s.parse::<f32>() {
                    store_abs_bias(Some(x));
                }
            }
        }
    } else {
        return false;
    }
    true
}

/// The `absb=` value on one old `car` line of tunes.txt (v1.1.x kept the ABS bias per car).
fn legacy_abs_bias(rest: &str) -> Option<f32> {
    rest.split_whitespace().find_map(|kv| {
        kv.strip_prefix("absb=")
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|x| x.is_finite())
            .map(|x| x.clamp(0.0, 1.0))
    })
}

/// The value to fold the old per-car ABS biases into: the one most saved cars shared (the first on a tie).
fn legacy_abs_bias_value(values: &[f32]) -> f32 {
    let mut best = values[0];
    let mut best_n = 0usize;
    for &v in values {
        let n = values.iter().filter(|&&x| (x - v).abs() < 1e-3).count();
        if n > best_n {
            best = v;
            best_n = n;
        }
    }
    best
}

fn store_abs_bias(v: Option<f32>) {
    *ABS_BIAS.lock().unwrap_or_else(|e| e.into_inner()) = v.map(|x| x.clamp(0.0, 1.0));
}

/// The front share of ABS braking, shared by every car (None: each car's own).
pub fn abs_bias() -> Option<f32> {
    *ABS_BIAS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Sets the global ABS bias (None: the car's own), applies it and keeps it in the settings file.
pub fn set_abs_bias(v: Option<f32>) {
    store_abs_bias(v);
    with(|st| {
        mark_settings(st);
        if st.car.is_some() {
            push(st);
        }
    });
}

/// Steps the global ABS bias, and keeps it in the settings file.
pub fn step_abs_bias(up: bool) {
    let own = handling::stock().map_or(0.5, |o| o.abs_bias);
    let mut v = abs_bias();
    step_abs(&mut v, own, up, 0.02, 0.0, 1.0);
    set_abs_bias(v);
}

/// The ABS bias row's text, whether it differs from the car's own, and its bar.
pub fn abs_bias_text() -> (String, bool, f32) {
    let t = lang::t();
    let own = handling::stock().map_or(0.5, |o| o.abs_bias);
    let set = abs_bias();
    let v = set.unwrap_or(own);
    (fill(t.bias_front, &[&format!("{:.0}", v * 100.0)]), set.is_some(), v.clamp(0.0, 1.0))
}

fn parse_model(s: &str) -> Option<u64> {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).ok()
}

/// Reads the fields of a `car` or `preset` line into a setup. Older save keys are still read for
/// migration, but are never written again.
fn parse_setup<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Setup {
    let mut setup = STOCK;
    for kv in parts.by_ref() {
        match kv.split_once('=') {
            Some(("hp", v)) => setup.hp = v.parse().ok().filter(|h: &f32| *h > 0.0),
            Some(("mult", v)) => setup.mult = v.parse().unwrap_or(1.0),
            Some(("top", v)) => setup.top_add = v.parse().unwrap_or(0),
            Some((k, v)) => {
                let opt = |v: &str| v.parse::<f32>().ok().filter(|x| x.is_finite());
                let h = &mut setup.h;
                match k {
                    // An older save: one grip multiplier for both axles.
                    "grip" => {
                        let x = opt(v).unwrap_or(1.0);
                        h.grip_front = x;
                        h.grip_rear = x;
                    }
                    "steer" => h.steer = opt(v).unwrap_or(1.0),
                    "brake" => h.brake = opt(v).unwrap_or(1.0),
                    "handbrake" => h.handbrake = opt(v).unwrap_or(1.0),
                    "bmpf" => h.bump_front = opt(v).unwrap_or(1.0),
                    "bmpr" => h.bump_rear = opt(v).unwrap_or(1.0),
                    "rbnf" => h.rebound_front = opt(v).unwrap_or(1.0),
                    "rbnr" => h.rebound_rear = opt(v).unwrap_or(1.0),
                    // An older save: one damping multiplier for both channels of an axle.
                    "dampf" => {
                        let x = opt(v).unwrap_or(1.0);
                        h.bump_front = x;
                        h.rebound_front = x;
                    }
                    "dampr" => {
                        let x = opt(v).unwrap_or(1.0);
                        h.bump_rear = x;
                        h.rebound_rear = x;
                    }
                    "spaf" => h.spring_a_front = opt(v).unwrap_or(1.0),
                    "spar" => h.spring_a_rear = opt(v).unwrap_or(1.0),
                    "spbf" => h.spring_b_front = opt(v).unwrap_or(1.0),
                    "spbr" => h.spring_b_rear = opt(v).unwrap_or(1.0),
                    // An older save: one multiplier for both axles.
                    "spa" => {
                        let x = opt(v).unwrap_or(1.0);
                        h.spring_a_front = x;
                        h.spring_a_rear = x;
                    }
                    "spb" => {
                        let x = opt(v).unwrap_or(1.0);
                        h.spring_b_front = x;
                        h.spring_b_rear = x;
                    }
                    // An older save: one multiplier for both axles; the bias keys are dropped.
                    "damping" => {
                        let x = opt(v).unwrap_or(1.0);
                        h.bump_front = x;
                        h.bump_rear = x;
                        h.rebound_front = x;
                        h.rebound_rear = x;
                    }
                    "mass" => h.mass = opt(v).unwrap_or(1.0),
                    "drag" => h.drag = opt(v).unwrap_or(1.0),
                    "dff" => h.downforce_front = opt(v).unwrap_or(1.0),
                    "dfr" => h.downforce_rear = opt(v).unwrap_or(1.0),
                    // An older save: one number for the whole car's downforce.
                    "downforce" => {
                        let x = opt(v).unwrap_or(1.0);
                        h.downforce_front = x;
                        h.downforce_rear = x;
                    }
                    "gripf" => h.grip_front = opt(v).unwrap_or(1.0),
                    "gripr" => h.grip_rear = opt(v).unwrap_or(1.0),
                    // An older save: the whole box's ratio scaling, which the final drive now is.
                    "gear" | "final" => h.final_drive = opt(v).unwrap_or(1.0),
                    "brakebias" => h.brake_bias = opt(v),
                    "drivebias" => h.drive_bias = opt(v),
                    "fdc" => h.front_drive[0] = opt(v),
                    "fdp" => h.front_drive[1] = opt(v),
                    "fdl" => h.front_drive[2] = opt(v),
                    "fat" => h.front_drive[3] = opt(v),
                    "dgf" => h.drive_grip_front = opt(v).unwrap_or(1.0),
                    "dgr" => h.drive_grip_rear = opt(v).unwrap_or(1.0),
                    _ if k.len() == 2 && k.starts_with('r') => {
                        if let Ok(i) = k[1..].parse::<usize>()
                            && (1..=8).contains(&i)
                        {
                            h.ratios[i - 1] = opt(v).unwrap_or(1.0);
                        }
                    }
                    "shiftpoint" => h.shift_point = opt(v),
                    "camf" => setup.wheels.camber_front = opt(v).unwrap_or(0.0),
                    "camr" => setup.wheels.camber_rear = opt(v).unwrap_or(0.0),
                    "trkf" => setup.wheels.track_front = opt(v).unwrap_or(0.0),
                    "trkr" => setup.wheels.track_rear = opt(v).unwrap_or(0.0),
                    "trb" => h.traction_bias = opt(v),
                    "lst" => h.low_speed_traction_loss = opt(v),
                    "tuf" => h.travel_up_front = opt(v),
                    "tur" => h.travel_up_rear = opt(v),
                    "tdf" => h.travel_down_front = opt(v),
                    "tdr" => h.travel_down_rear = opt(v),
                    "coml" => h.com_long = opt(v),
                    "comh" => h.com_height = opt(v),
                    "ix" => h.inertia[0] = opt(v),
                    "iy" => h.inertia[1] = opt(v),
                    "iz" => h.inertia[2] = opt(v),
                    "sup" => h.shift_up_delay = opt(v),
                    "sdn" => h.shift_down_delay = opt(v),
                    "vol" => setup.volume = opt(v).unwrap_or(0.0),
                    "cam" => setup.cam = v.parse().unwrap_or(0).min(5),
                    "engine" => setup.engine = u32::from_str_radix(v.trim_start_matches("0x"), 16).ok(),
                    _ if k.starts_with("stance") => {
                        if let (Ok(i), Ok(item)) =
                            (k[6..].parse::<usize>(), u32::from_str_radix(v.trim_start_matches("0x"), 16))
                            && i < setup.stance.len()
                        {
                            setup.stance[i] = Some(item);
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    setup
}

fn encode_name(name: &str) -> String {
    name.as_bytes().iter().map(|b| format!("{b:02x}")).collect()
}

fn decode_name(hex: &str) -> Option<String> {
    let bytes = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok()).collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

/// Trims a preset name, drops control characters and caps its length.
fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(PRESET_NAME_MAX).collect::<String>().trim().to_owned()
}

/// A free name for a model's list: the asked one, or the first `name (2)`, `name (3)`...
fn unique_name(existing: &[Preset], want: &str, skip: Option<usize>) -> String {
    let base = clean_name(want);
    let base = if base.is_empty() { "Preset".to_owned() } else { base };
    let taken = |n: &str| existing.iter().enumerate().any(|(i, p)| Some(i) != skip && p.name.eq_ignore_ascii_case(n));
    if !taken(&base) {
        return base;
    }
    for k in 2..1000 {
        let suffix = format!(" ({k})");
        let room = PRESET_NAME_MAX.saturating_sub(suffix.chars().count());
        let head: String = base.chars().take(room).collect();
        let candidate = format!("{}{}", head.trim_end(), suffix);
        if !taken(&candidate) {
            return candidate;
        }
    }
    base
}

fn parse_preset_line(line: &str) -> Option<(u64, Preset)> {
    let line = line.split(" #").next().unwrap_or(line).trim();
    let rest = line.strip_prefix("preset ")?;
    let mut parts = rest.split_whitespace();
    let model = parts.next().and_then(parse_model)?;
    let mut name = None;
    let mut fields = Vec::new();
    for part in parts {
        if name.is_none()
            && let Some(hex) = part.strip_prefix("name=")
        {
            name = decode_name(hex).map(|n| clean_name(&n)).filter(|n| !n.is_empty());
        } else {
            fields.push(part);
        }
    }
    let name = name?;
    let setup = canonical_preset(&parse_setup(&mut fields.into_iter()));
    Some((model, Preset { name, setup }))
}

fn load_presets(st: &mut State) {
    let Some(text) = presets_path().and_then(|p| std::fs::read_to_string(p).ok()) else { return };
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let Some((model, preset)) = parse_preset_line(line) else { continue };
        let list = st.presets.entry(model).or_default();
        if list.len() >= PRESET_MAX {
            continue;
        }
        let name = unique_name(list, &preset.name, None);
        list.push(Preset { name, setup: preset.setup });
    }
}

fn write(st: &State) {
    let Some(path) = path() else { return };
    let mut out = String::from("# HORIZON saved tunes: one car model a line (hp: engine power asked; top: mph added)\n");
    for (model, s) in &st.saved {
        out += &format!("car {model:#018x} {} # {}\n", setup_fields(s), car_name(*model));
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, out) {
        tracing::warn!(error = %e, "horizon: saved tunes not written");
    }
}

/// Writes the global settings (interface, speedometer, driver assists), shared by every car; true
/// when the file was written.
fn write_settings() -> bool {
    let Some(path) = settings_path() else { return false };
    let mut out = String::from(
        "# HORIZON settings v1: interface, speedometer and driver assists (shared by every car)\n",
    );
    out += &format!(
        "lang={}\nspeedo={}\nspeedo_x={:.6}\nspeedo_y={:.6}\nspeedo_size={}\nsmoke={}\ntcr={}\ntcr_slip={}\ntcr_cut={}\nlc={}\nlc_rpm={}\nabs={}\n",
        crate::lang::lang().code(),
        crate::speedo::style().code(),
        crate::speedo::offset_x_normalized(),
        crate::speedo::offset_y_normalized(),
        crate::speedo::size_percent(),
        crate::bench_route::smoke::level(),
        u8::from(crate::bench_route::assists::tcr_enabled()),
        crate::bench_route::assists::tcr_slip_percent(),
        crate::bench_route::assists::tcr_cut_percent(),
        u8::from(crate::bench_route::assists::lc_enabled()),
        crate::bench_route::assists::lc_rpm_percent(),
        u8::from(crate::bench_route::assists::abs_enabled())
    );
    if let Some(v) = abs_bias() {
        out += &format!("abs_bias={v:.3}\n");
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, out) {
        tracing::warn!(error = %e, "horizon: settings not written");
        return false;
    }
    true
}

/// The fields of a tune, shared by `tunes.txt`'s `car` lines and `presets.txt`'s `preset` lines.
fn setup_fields(s: &Setup) -> String {
    setup_fields_with(s, true)
}

/// A preset's fields: the whole car setup except the volume, which stays a car preference.
fn preset_fields(s: &Setup) -> String {
    setup_fields_with(s, false)
}

fn setup_fields_with(s: &Setup, with_volume: bool) -> String {
    let hp = s.hp.map_or("-".to_owned(), |h| format!("{h:.0}"));
    let h = &s.h;
    let mut extra = format!(
        " gripf={:.2} gripr={:.2} steer={:.2} brake={:.2} handbrake={:.2} bmpf={:.2} bmpr={:.2} rbnf={:.2} rbnr={:.2} spaf={:.2} spar={:.2} spbf={:.2} spbr={:.2} mass={:.2} dff={:.2} dfr={:.2} drag={:.2} final={:.2}",
        h.grip_front, h.grip_rear, h.steer, h.brake, h.handbrake, h.bump_front, h.bump_rear,
        h.rebound_front, h.rebound_rear, h.spring_a_front, h.spring_a_rear, h.spring_b_front,
        h.spring_b_rear, h.mass, h.downforce_front, h.downforce_rear, h.drag, h.final_drive
    );
    for (i, k) in h.ratios.iter().enumerate() {
        if (k - 1.0).abs() > 1e-3 {
            extra += &format!(" r{}={k:.2}", i + 1);
        }
    }
    if let Some(rpm) = h.shift_point {
        extra += &format!(" shiftpoint={rpm:.0}");
    }
    if let Some(b) = h.brake_bias {
        extra += &format!(" brakebias={b:.2}");
    }
    if let Some(b) = h.drive_bias {
        extra += &format!(" drivebias={b:.2}");
    }
    if let Some(v) = h.front_drive[0] {
        extra += &format!(" fdc={v:.2}");
    }
    if let Some(v) = h.front_drive[1] {
        extra += &format!(" fdp={v:.2}");
    }
    if let Some(v) = h.front_drive[2] {
        extra += &format!(" fdl={v:.2}");
    }
    if let Some(v) = h.front_drive[3] {
        extra += &format!(" fat={v:.2}");
    }
    if (h.drive_grip_front - 1.0).abs() > 1e-3 {
        extra += &format!(" dgf={:.2}", h.drive_grip_front);
    }
    if (h.drive_grip_rear - 1.0).abs() > 1e-3 {
        extra += &format!(" dgr={:.2}", h.drive_grip_rear);
    }
    if let Some(v) = h.traction_bias {
        extra += &format!(" trb={v:.3}");
    }
    if let Some(v) = h.low_speed_traction_loss {
        extra += &format!(" lst={v:.3}");
    }
    if let Some(v) = h.travel_up_front {
        extra += &format!(" tuf={v:.1}");
    }
    if let Some(v) = h.travel_up_rear {
        extra += &format!(" tur={v:.1}");
    }
    if let Some(v) = h.travel_down_front {
        extra += &format!(" tdf={v:.1}");
    }
    if let Some(v) = h.travel_down_rear {
        extra += &format!(" tdr={v:.1}");
    }
    if let Some(v) = h.com_long {
        extra += &format!(" coml={v:.1}");
    }
    if let Some(v) = h.com_height {
        extra += &format!(" comh={v:.1}");
    }
    for (k, v) in [("ix", h.inertia[0]), ("iy", h.inertia[1]), ("iz", h.inertia[2])] {
        if let Some(v) = v {
            extra += &format!(" {k}={v:.3}");
        }
    }
    if let Some(v) = h.shift_up_delay {
        extra += &format!(" sup={v:.0}");
    }
    if let Some(v) = h.shift_down_delay {
        extra += &format!(" sdn={v:.0}");
    }
    let wh = &s.wheels;
    extra += &format!(
        " camf={:.1} camr={:.1} trkf={:.3} trkr={:.3}",
        wh.camber_front, wh.camber_rear, wh.track_front, wh.track_rear
    );
    if with_volume {
        extra += &format!(" vol={:.0}", s.volume);
    }
    if s.cam > 0 {
        extra += &format!(" cam={}", s.cam);
    }
    if let Some(e) = s.engine {
        extra += &format!(" engine={e:#010x}");
    }
    for (i, item) in s.stance.iter().enumerate() {
        if let Some(item) = item {
            extra += &format!(" stance{i}={item:#010x}");
        }
    }
    // The multiplier is always saved, also beside an hp target: with the stock horsepower unreadable
    // on a later launch it is the fallback the tune keeps (see `push`).
    format!("hp={hp} mult={:.2} top={}{extra}", s.mult, s.top_add)
}

fn round_to(v: f32, scale: f32) -> f32 {
    (v * scale).round() / scale
}

fn round_opt(v: Option<f32>, scale: f32) -> Option<f32> {
    v.map(|x| round_to(x, scale))
}

/// Rounds a tune to the precision the saved file keeps: a preset loaded from disk and the same tune
/// stepped in the menu compare equal, whatever float noise the steps left behind.
fn canonical(s: &Setup) -> Setup {
    let mut c = *s;
    c.hp = round_opt(c.hp, 1.0);
    // With an hp target the multiplier is worked out from the car's stock horsepower; the saved
    // `mult` is only the fallback for a car whose stock is unreadable, so it is not compared.
    c.mult = if c.hp.is_some() { 1.0 } else { round_to(c.mult, 100.0) };
    c.volume = round_to(c.volume, 1.0);
    let h = &mut c.h;
    for v in [
        &mut h.grip_front,
        &mut h.grip_rear,
        &mut h.steer,
        &mut h.brake,
        &mut h.handbrake,
        &mut h.bump_front,
        &mut h.bump_rear,
        &mut h.rebound_front,
        &mut h.rebound_rear,
        &mut h.spring_a_front,
        &mut h.spring_a_rear,
        &mut h.spring_b_front,
        &mut h.spring_b_rear,
        &mut h.mass,
        &mut h.downforce_front,
        &mut h.downforce_rear,
        &mut h.drag,
        &mut h.drive_grip_front,
        &mut h.drive_grip_rear,
        &mut h.final_drive,
    ] {
        *v = round_to(*v, 100.0);
    }
    for k in &mut h.ratios {
        *k = round_to(*k, 100.0);
    }
    h.brake_bias = round_opt(h.brake_bias, 100.0);
    h.drive_bias = round_opt(h.drive_bias, 100.0);
    h.front_drive = h.front_drive.map(|v| round_opt(v, 100.0));
    h.traction_bias = round_opt(h.traction_bias, 1000.0);
    h.low_speed_traction_loss = round_opt(h.low_speed_traction_loss, 1000.0);
    h.travel_up_front = round_opt(h.travel_up_front, 10.0);
    h.travel_up_rear = round_opt(h.travel_up_rear, 10.0);
    h.travel_down_front = round_opt(h.travel_down_front, 10.0);
    h.travel_down_rear = round_opt(h.travel_down_rear, 10.0);
    h.com_long = round_opt(h.com_long, 10.0);
    h.com_height = round_opt(h.com_height, 10.0);
    h.inertia = h.inertia.map(|v| round_opt(v, 1000.0));
    h.shift_up_delay = round_opt(h.shift_up_delay, 1.0);
    h.shift_down_delay = round_opt(h.shift_down_delay, 1.0);
    h.shift_point = round_opt(h.shift_point, 1.0);
    h.abs_bias = None;
    c.wheels.camber_front = round_to(c.wheels.camber_front, 10.0);
    c.wheels.camber_rear = round_to(c.wheels.camber_rear, 10.0);
    c.wheels.track_front = round_to(c.wheels.track_front, 1000.0);
    c.wheels.track_rear = round_to(c.wheels.track_rear, 1000.0);
    c
}

/// A preset's canonical setup: the whole car setup except the volume, which is not part of a preset.
fn canonical_preset(s: &Setup) -> Setup {
    let mut p = canonical(s);
    p.volume = 0.0;
    p
}

fn write_presets(st: &State) {
    let Some(path) = presets_path() else { return };
    let mut out = String::from("# HORIZON presets v1: one named tune a line, per car model\n");
    for (model, list) in &st.presets {
        for p in list {
            out += &format!(
                "preset {model:#018x} name={} {} # {}\n",
                encode_name(&p.name),
                preset_fields(&p.setup),
                p.name.replace(['\n', '\r'], " ")
            );
        }
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&path, out) {
        tracing::warn!(error = %e, "horizon: presets not written");
    }
}

fn with<T>(f: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(load))
}

/// Writes the tunes now, and clears what was waiting.
fn save_now(st: &mut State) {
    write(st);
    st.dirty = false;
    st.dirty_at = None;
}

/// Writes the tunes now if a change is waiting (the menu closed, say).
pub fn save_pending() {
    with(|st| {
        if st.dirty {
            save_now(st);
        }
        if st.presets_dirty {
            write_presets(st);
            st.presets_dirty = false;
            st.presets_dirty_at = None;
        }
        if st.settings_dirty {
            write_settings();
            st.settings_dirty = false;
            st.settings_dirty_at = None;
        }
    });
}

fn current_model(st: &State) -> Option<u64> {
    st.car.or_else(game::vehicle_model)
}

/// The presets saved for the car model the player is in, in save order.
pub fn presets() -> Vec<PresetInfo> {
    with(|st| {
        let Some(model) = current_model(st) else { return Vec::new() };
        st.presets
            .get(&model)
            .map(|list| {
                let now = canonical_preset(&st.setup);
                list.iter().map(|p| PresetInfo { name: p.name.clone(), loaded: p.setup == now }).collect()
            })
            .unwrap_or_default()
    })
}

/// What the presets row shows: the name of the preset the current tune matches, else the stock label
/// when the tune is the car's own, else the modified label.
pub fn preset_row_text() -> String {
    with(|st| {
        if let Some(model) = current_model(st)
            && let Some(p) = st
                .presets
                .get(&model)
                .and_then(|list| list.iter().find(|p| p.setup == canonical_preset(&st.setup)))
        {
            return p.name.clone();
        }
        let t = lang::t();
        if st.setup == STOCK { t.stock.to_owned() } else { t.p.modified.to_owned() }
    })
}

/// The default name for a new preset of the current car model (`Preset 1`, `Preset 2`, ...).
pub fn next_preset_name() -> String {
    with(|st| {
        let list = current_model(st).and_then(|m| st.presets.get(&m)).map(Vec::as_slice).unwrap_or(&[]);
        let base = fill(lang::t().p.default_name, &[&(list.len() + 1).to_string()]);
        unique_name(list, &base, None)
    })
}

/// Characters a preset name may be typed with in the menu.
pub fn preset_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.')
}

/// Saves the current tune as a new preset for the current car model; the name it ended up with.
pub fn save_preset(name: &str) -> Option<String> {
    with(|st| {
        let model = current_model(st)?;
        let setup = canonical_preset(&st.setup);
        let list = st.presets.entry(model).or_default();
        if list.len() >= PRESET_MAX {
            return None;
        }
        let name = unique_name(list, name, None);
        list.push(Preset { name: name.clone(), setup });
        st.presets_dirty = true;
        st.presets_dirty_at = Some(Instant::now());
        Some(name)
    })
}

/// Loads a preset of the current car model into the current tune, and applies it to the car.
pub fn load_preset(index: usize) -> Option<String> {
    with(|st| {
        let model = current_model(st)?;
        let p = st.presets.get(&model)?.get(index)?.clone();
        // The volume is a car preference outside presets: keep the one the car has now.
        let volume = st.setup.volume;
        st.setup = p.setup;
        st.setup.volume = volume;
        st.pushed = None;
        st.pushed_abs = None;
        st.saved.insert(model, st.setup);
        st.dirty = true;
        st.dirty_at = Some(Instant::now());
        push(st);
        tracing::info!(preset = %p.name, "horizon: preset loaded");
        Some(p.name)
    })
}

/// Overwrites a preset with the current tune.
pub fn overwrite_preset(index: usize) -> Option<String> {
    with(|st| {
        let model = current_model(st)?;
        let setup = canonical_preset(&st.setup);
        let list = st.presets.get_mut(&model)?;
        let p = list.get_mut(index)?;
        p.setup = setup;
        let name = p.name.clone();
        st.presets_dirty = true;
        st.presets_dirty_at = Some(Instant::now());
        Some(name)
    })
}

/// Renames a preset; the name it ended up with (unique within the model).
pub fn rename_preset(index: usize, name: &str) -> Option<String> {
    with(|st| {
        let model = current_model(st)?;
        let list = st.presets.get_mut(&model)?;
        list.get(index)?;
        let name = unique_name(list, name, Some(index));
        list[index].name = name.clone();
        st.presets_dirty = true;
        st.presets_dirty_at = Some(Instant::now());
        Some(name)
    })
}

/// Deletes a preset; the name it had.
pub fn delete_preset(index: usize) -> Option<String> {
    with(|st| {
        let model = current_model(st)?;
        let list = st.presets.get_mut(&model)?;
        if index >= list.len() {
            return None;
        }
        let p = list.remove(index);
        st.presets_dirty = true;
        st.presets_dirty_at = Some(Instant::now());
        Some(p.name)
    })
}

/// The car's name: its model key (the menu lists no makes or models).
pub fn car_name(model: u64) -> String {
    format!("Car {:08x}", model >> 32)
}

/// The car's stock horsepower, once read.
///
/// Read from the gearbox, which can for a moment be a nearby car's (2026-12-07: the multiplier swung between
/// x0.49 and x1.0): a reading counts once it has held for ten looks in a row, and is then kept for this car.
pub fn stock_hp() -> Option<f32> {
    #[cfg(windows)]
    {
        struct Seen {
            car: Option<u64>,
            kept: Option<f32>,
            last: f32,
            same: u32,
        }
        static SEEN: Mutex<Seen> = Mutex::new(Seen { car: None, kept: None, last: 0.0, same: 0 });
        let car = game::vehicle_model();
        let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        if car.is_some() && car != seen.car {
            *seen = Seen { car, kept: None, last: 0.0, same: 0 };
            KEPT_HP.store(0, Ordering::Relaxed);
        }
        if seen.kept.is_none()
            && let Some(r) = crate::manual_gearbox::power().map(|p| p.0).filter(|h| h.is_finite() && *h > 1.0)
        {
            if (r - seen.last).abs() < 0.5 {
                seen.same += 1;
                if seen.same >= 10 {
                    seen.kept = Some(r);
                    KEPT_HP.store(r.to_bits(), Ordering::Relaxed);
                    tracing::info!(hp = r, "horizon: stock horsepower kept for this car");
                }
            } else {
                seen.last = r;
                seen.same = 0;
            }
        }
        seen.kept
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The stock horsepower as last kept, with no lock and no game call: what the menu and the steps read (the
/// look runs on the present thread, every key repeat, and must not wait on the game's own tick).
pub fn kept_hp() -> Option<f32> {
    match KEPT_HP.load(Ordering::Relaxed) {
        0 => None,
        bits => Some(f32::from_bits(bits)),
    }
}

/// The multiplier a setup asks of the game.
fn multiplier(s: &Setup) -> f32 {
    match (s.hp, kept_hp()) {
        (Some(hp), Some(stock)) => (hp / stock).clamp(0.1, 100.0),
        _ => s.mult,
    }
}

/// The engine power multiplier the current tune asks for (1.0 stock): the power chart scales by it.
pub fn power_scale(s: &Setup) -> f32 {
    multiplier(s)
}

/// Tells the game what the setup asks for, and only that: every step of a slider used to re-apply the whole
/// tune (stance and wheels included, which take the game's locks), which is what made a held slider stutter.
fn push(st: &mut State) {
    let mut s = st.setup;
    let power = multiplier(&s);
    if s.hp.is_some() && kept_hp().is_some() {
        // Keep the multiplier the hp target works out to: it is saved with the tune as the fallback
        // for a car whose stock horsepower cannot be read on a later launch.
        s.mult = round_to(power, 100.0);
        st.setup.mult = s.mult;
    }
    let fresh = st.pushed.is_none();
    let was = st.pushed.unwrap_or(STOCK);
    if fresh || s.hp != was.hp || s.mult != was.mult || s.top_add != was.top_add {
        game::set_tune(game::Tune { power, top_speed_add: s.top_add as f32 * 0.447_04 });
    }
    let mut h = s.h;
    h.abs_bias = abs_bias();
    if fresh || s.h != was.h || st.pushed_abs != Some(h.abs_bias) {
        handling::set(h);
    }
    if fresh || s.stance != was.stance {
        crate::bench_route::stance::set_all(s.stance);
    }
    if fresh || s.wheels != was.wheels {
        crate::bench_route::wheels::set(s.wheels);
    }
    if fresh || s.volume != was.volume {
        crate::bench_route::carvol::set(s.volume);
    }
    if fresh || s.engine != was.engine {
        crate::bench_route::enginesnd::set(s.engine);
    }
    if fresh || s.cam != was.cam {
        crate::bench_route::carvol::set_cam(s.cam);
    }
    st.pushed = Some(s);
    st.pushed_abs = Some(h.abs_bias);
}

/// One look, each input poll: a new car starts stock, or with its saved tune (auto-load).
pub fn tick() {
    // The stock reading settles over the first looks in a car.
    let _ = stock_hp();
    let car = game::vehicle_model();
    let migrated = take_migrated_stance();
    with(|st| {
        // The tunes go to disk once the edits have settled.
        if st.dirty && st.dirty_at.is_some_and(|at| at.elapsed() >= SAVE_AFTER) {
            save_now(st);
        }
        if st.presets_dirty && st.presets_dirty_at.is_some_and(|at| at.elapsed() >= SAVE_AFTER) {
            write_presets(st);
            st.presets_dirty = false;
            st.presets_dirty_at = None;
        }
        if st.settings_dirty && st.settings_dirty_at.is_some_and(|at| at.elapsed() >= SAVE_AFTER) {
            write_settings();
            st.settings_dirty = false;
            st.settings_dirty_at = None;
        }
        if car.is_none() || car == st.car {
            // The stock reading may come after the car did: the multiplier follows it.
            if car.is_some() && st.setup.hp.is_some() {
                push(st);
            }
            if let Some(stance) = migrated {
                if let Some(model) = car {
                    st.setup.stance = stance;
                    st.saved.insert(model, st.setup);
                    st.dirty = true;
                    st.dirty_at = Some(Instant::now());
                    push(st);
                } else {
                    *PENDING_MIGRATED.lock().unwrap_or_else(|e| e.into_inner()) = Some(stance);
                }
            }
            return;
        }
        st.car = car;
        // A new car has had none of it: the whole tune is pushed again.
        st.pushed = None;
        st.pushed_abs = None;
        let model = car.unwrap_or_default();
        st.setup = match st.saved.get(&model) {
            Some(s) => {
                tracing::info!(
                    car = %car_name(model),
                    hp = ?s.hp,
                    mult = s.mult,
                    top_add = s.top_add,
                    stance = ?s.stance,
                    engine = ?s.engine,
                    cam = s.cam,
                    volume = s.volume,
                    "horizon: saved tune loaded"
                );
                *s
            }
            _ => STOCK,
        };
        if let Some(stance) = migrated {
            st.setup.stance = stance;
            st.saved.insert(model, st.setup);
            st.dirty = true;
            st.dirty_at = Some(Instant::now());
        }
        push(st);
    });
}

pub fn setup() -> Setup {
    with(|st| st.setup)
}

/// Picks the interface language, and keeps it in the settings file for the next start.
pub fn set_language(l: crate::lang::Lang) {
    // Reads the file first (its saved language included), so the pick made here wins.
    with(|st| {
        crate::lang::set(l);
        mark_settings(st);
    });
}

/// Steps the speedometer style (Analogue -> Digital -> Off), and keeps it in the settings file.
pub fn step_speedometer(up: bool) {
    // Reads the file first (its saved style included), so the pick made here wins.
    with(|st| {
        let next = crate::speedo::style().cycle(up);
        crate::speedo::set_style(next);
        mark_settings(st);
    });
}

/// Steps the speedometer's horizontal offset, and keeps it in the settings file.
pub fn step_speedo_offset_x(up: bool) {
    with(|st| {
        crate::speedo::step_offset_x(up);
        mark_settings(st);
    });
}

/// Steps the speedometer's vertical offset, and keeps it in the settings file.
pub fn step_speedo_offset_y(up: bool) {
    with(|st| {
        crate::speedo::step_offset_y(up);
        mark_settings(st);
    });
}

/// Steps the speedometer's size, and keeps it in the settings file.
pub fn step_speedo_size(up: bool) {
    with(|st| {
        crate::speedo::step_size(up);
        mark_settings(st);
    });
}

fn mark_settings(st: &mut State) {
    st.settings_dirty = true;
    st.settings_dirty_at = Some(Instant::now());
}

/// Turns traction control on or off, and keeps it in the tunes file.
pub fn set_tcr_enabled(on: bool) {
    with(|st| {
        crate::bench_route::assists::set_tcr_enabled(on);
        mark_settings(st);
    });
}

/// Steps the traction control slip limit, and keeps it in the tunes file.
pub fn step_tcr_slip(up: bool) {
    with(|st| {
        crate::bench_route::assists::step_tcr_slip(up);
        mark_settings(st);
    });
}

/// Steps the traction control power cut, and keeps it in the tunes file.
pub fn step_tcr_cut(up: bool) {
    with(|st| {
        crate::bench_route::assists::step_tcr_cut(up);
        mark_settings(st);
    });
}

/// Turns launch control on or off, and keeps it in the tunes file.
pub fn set_lc_enabled(on: bool) {
    with(|st| {
        crate::bench_route::assists::set_lc_enabled(on);
        mark_settings(st);
    });
}

/// Turns ABS on or off, and keeps it in the tunes file.
pub fn set_abs_enabled(on: bool) {
    with(|st| {
        crate::bench_route::assists::set_abs_enabled(on);
        mark_settings(st);
    });
}

/// Steps the launch control target RPM, and keeps it in the tunes file.
pub fn step_lc_rpm(up: bool) {
    with(|st| {
        crate::bench_route::assists::step_lc_rpm(up);
        mark_settings(st);
    });
}

/// Changes the tune; auto-saved for this car.
pub fn change(f: impl FnOnce(&mut Setup)) {
    with(|st| {
        f(&mut st.setup);
        push(st);
        if let Some(c) = st.car {
            st.saved.insert(c, st.setup);
            st.dirty = true;
            st.dirty_at = Some(Instant::now());
        }
    });
}

/// Engine power one step up or down (hp from the stock reading, or a multiplier without one).
pub fn step_power(up: bool) {
    let stock = kept_hp();
    change(|s| match stock {
        Some(stock) => {
            let now = s.hp.unwrap_or(stock);
            // Steps on round numbers: 412 goes to 425, then 450...
            let next = if up {
                ((now / HP_STEP).floor() + 1.0) * HP_STEP
            } else {
                ((now / HP_STEP).ceil() - 1.0) * HP_STEP
            };
            let next = next.clamp(stock * HP_LEAST_SHARE, HP_MOST);
            // Back across stock: stock itself.
            s.hp = if (now - stock) * (next - stock) < 0.0 || (next - stock).abs() < 1.0 { None } else { Some(next) };
            s.mult = 1.0;
        }
        None => {
            s.mult = (s.mult + if up { MULT_STEP } else { -MULT_STEP }).clamp(0.25, MULT_MOST);
        }
    });
}

pub fn step_top(up: bool) {
    change(|s| s.top_add = if up { (s.top_add + TOP_STEP).min(TOP_MOST) } else { s.top_add.saturating_sub(TOP_STEP) });
}

pub fn reset() {
    with(|st| {
        st.setup = STOCK;
        // A car put back to stock has no saved tune left to auto-load.
        if let Some(c) = st.car {
            st.saved.remove(&c);
        }
        st.dirty = true;
        st.dirty_at = Some(Instant::now());
        push(st);
    });
}

/// The engine power row's text: "STOCK 412 > 600 HP" and the like.
pub fn power_text(s: &Setup) -> String {
    let t = lang::t();
    match (kept_hp(), s.hp) {
        (Some(stock), Some(hp)) => fill(t.power_change, &[&format!("{stock:.0}"), &format!("{hp:.0}")]),
        (Some(stock), None) => fill(t.power, &[&format!("{stock:.0}")]),
        // Without a stock horsepower reading the floor only applies the multiplier: show that, not a HP
        // target the engine cannot be given yet.
        _ if (s.mult - 1.0).abs() > 1e-3 => format!("x{:.2}", s.mult),
        _ => t.stock.to_owned(),
    }
}

/// The engine power row's bar: how far toward the most.
pub fn power_share(s: &Setup) -> f32 {
    match (s.hp, kept_hp()) {
        (Some(hp), Some(_)) => hp / HP_MOST,
        (_, Some(stock)) => stock / HP_MOST,
        _ => (s.mult - 0.25) / (MULT_MOST - 0.25),
    }
}

/// A handling row (experimental).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HRow {
    GripFront,
    GripRear,
    Steer,
    Brake,
    BrakeBias,
    Handbrake,
    DriveBias,
    DrivePreset,
    FrontCoupling,
    FrontPreload,
    FrontLock,
    FrontAxle,
    DriveGripFront,
    DriveGripRear,
    HeightFront,
    HeightRear,
    BumpFront,
    BumpRear,
    ReboundFront,
    ReboundRear,
    SpringAFront,
    SpringARear,
    SpringBFront,
    SpringBRear,
    Mass,
    DownforceFront,
    DownforceRear,
    Drag,
    FinalDrive,
    /// A forward gear's ratio multiplier: 0 is the first gear.
    Gear(usize),
    /// The engine speed the gearbox shifts up at, RPM (the car's own when unset).
    ShiftPoint,
    TractionBias,
    LowSpeedTraction,
    TravelUpFront,
    TravelUpRear,
    TravelDownFront,
    TravelDownRear,
    ComLong,
    ComHeight,
    ShiftUp,
    ShiftDown,
    InertiaX,
    InertiaY,
    InertiaZ,
}

impl HRow {
    pub fn label(self) -> String {
        let t = lang::t();
        match self {
            HRow::GripFront
            | HRow::DriveGripFront
            | HRow::BumpFront
            | HRow::ReboundFront
            | HRow::SpringAFront
            | HRow::SpringBFront
            | HRow::DownforceFront
            | HRow::TravelUpFront
            | HRow::TravelDownFront
            | HRow::HeightFront => t.sub_front.to_owned(),
            HRow::GripRear
            | HRow::DriveGripRear
            | HRow::BumpRear
            | HRow::ReboundRear
            | HRow::SpringARear
            | HRow::SpringBRear
            | HRow::DownforceRear
            | HRow::TravelUpRear
            | HRow::TravelDownRear
            | HRow::HeightRear => t.sub_rear.to_owned(),
            HRow::Steer => t.h_steer.to_owned(),
            HRow::Brake => t.h_brake.to_owned(),
            HRow::BrakeBias => t.h_brake_bias.to_owned(),
            HRow::Handbrake => t.h_handbrake.to_owned(),
            HRow::DriveBias => t.h_drive_bias.to_owned(),
            HRow::DrivePreset => t.h_drive_preset.to_owned(),
            HRow::FrontCoupling => t.h_front_coupling.to_owned(),
            HRow::FrontPreload => t.h_front_preload.to_owned(),
            HRow::FrontLock => t.h_front_lock.to_owned(),
            HRow::FrontAxle => t.h_front_axle.to_owned(),
            HRow::Mass => t.h_mass.to_owned(),
            HRow::Drag => t.h_drag.to_owned(),
            HRow::FinalDrive => t.h_final_drive.to_owned(),
            HRow::Gear(i) => fill(t.h_gear, &[&(i + 1).to_string()]),
            HRow::ShiftPoint => t.h_shift_rpm.to_owned(),
            HRow::TractionBias => t.h_traction_bias.to_owned(),
            HRow::LowSpeedTraction => t.h_low_speed_traction.to_owned(),
            HRow::ComLong => t.h_com_long.to_owned(),
            HRow::ComHeight => t.h_com_height.to_owned(),
            HRow::ShiftUp => t.h_shift_up.to_owned(),
            HRow::ShiftDown => t.h_shift_down.to_owned(),
            HRow::InertiaX => t.h_inertia_x.to_owned(),
            HRow::InertiaY => t.h_inertia_y.to_owned(),
            HRow::InertiaZ => t.h_inertia_z.to_owned(),
        }
    }
}

fn step_mult(v: &mut f32, up: bool, step: f32, lo: f32, hi: f32) {
    *v = ((*v + if up { step } else { -step }) / step).round() * step;
    *v = v.clamp(lo, hi);
}

fn step_opt(v: &mut Option<f32>, own: f32, up: bool, step: f32) {
    step_abs(v, own, up, step, 0.0, 1.0);
}

/// One step of a handling row.
pub fn step_handling(row: HRow, up: bool) {
    let own = handling::stock().unwrap_or_default();
    // A preset is a whole set of drive values, not one: picked, it is written over the car.
    if row == HRow::DrivePreset {
        let cur = drive_preset_of(&setup().h);
        let next = if cur < 4 { (cur + if up { 1 } else { 3 }) % 4 } else if up { 1 } else { 3 };
        change(|s| apply_preset(next, &mut s.h));
        return;
    }
    let gears = (own.gears as usize).min(8);
    change(|s| {
        let h = &mut s.h;
        let stance = &mut s.stance;
        match row {
            HRow::GripFront => step_mult(&mut h.grip_front, up, 0.05, 0.3, 3.0),
            HRow::GripRear => step_mult(&mut h.grip_rear, up, 0.05, 0.3, 3.0),
            HRow::Steer => step_mult(&mut h.steer, up, 0.05, 0.5, 2.0),
            HRow::Brake => step_mult(&mut h.brake, up, 0.1, 0.2, 5.0),
            HRow::BrakeBias => step_opt(&mut h.brake_bias, own.brake_bias, up, 0.05),
            HRow::Handbrake => step_mult(&mut h.handbrake, up, 0.1, 0.2, 5.0),
            HRow::DriveBias => step_opt(&mut h.drive_bias, own.drive_bias.max(0.0), up, 0.05),
            HRow::FrontCoupling => step_abs(&mut h.front_drive[0], own.front_drive[0], up, 0.05, 0.0, 3.0),
            HRow::FrontPreload => step_abs(&mut h.front_drive[1], own.front_drive[1], up, 0.05, 0.0, 3.0),
            HRow::FrontLock => step_abs(&mut h.front_drive[2], own.front_drive[2], up, 0.05, 0.0, 2.0),
            HRow::FrontAxle => step_abs(&mut h.front_drive[3], own.front_drive[3], up, 0.05, 0.0, 1.0),
            HRow::DriveGripFront => step_mult(&mut h.drive_grip_front, up, 0.1, 0.0, 3.0),
            HRow::DriveGripRear => step_mult(&mut h.drive_grip_rear, up, 0.1, 0.0, 3.0),
            HRow::HeightFront => {
                let kind = crate::bench_route::stance::HEIGHT_FRONT;
                stance[kind] = crate::bench_route::stance::step(kind, stance[kind], up);
            }
            HRow::HeightRear => {
                let kind = crate::bench_route::stance::HEIGHT_REAR;
                stance[kind] = crate::bench_route::stance::step(kind, stance[kind], up);
            }
            HRow::BumpFront => step_mult(&mut h.bump_front, up, 0.1, 0.1, 10.0),
            HRow::BumpRear => step_mult(&mut h.bump_rear, up, 0.1, 0.1, 10.0),
            HRow::ReboundFront => step_mult(&mut h.rebound_front, up, 0.1, 0.1, 10.0),
            HRow::ReboundRear => step_mult(&mut h.rebound_rear, up, 0.1, 0.1, 10.0),
            HRow::SpringAFront => step_mult(&mut h.spring_a_front, up, 0.1, 0.0, 10.0),
            HRow::SpringARear => step_mult(&mut h.spring_a_rear, up, 0.1, 0.0, 10.0),
            HRow::SpringBFront => step_mult(&mut h.spring_b_front, up, 0.1, 0.0, 10.0),
            HRow::SpringBRear => step_mult(&mut h.spring_b_rear, up, 0.1, 0.0, 10.0),
            HRow::Mass => step_mult(&mut h.mass, up, 0.05, 0.5, 2.0),
            HRow::DownforceFront => step_mult(&mut h.downforce_front, up, 0.1, 0.0, 5.0),
            HRow::DownforceRear => step_mult(&mut h.downforce_rear, up, 0.1, 0.0, 5.0),
            HRow::Drag => step_mult(&mut h.drag, up, 0.5, 0.0, 30.0),
            HRow::FinalDrive => step_mult(&mut h.final_drive, up, 0.05, 0.6, 1.6),
            // A gear the car does not have is left alone. Higher gears stay at or below the gear before
            // them, so the ratios remain in descending order however the rows are stepped.
            HRow::Gear(i) if i < gears => {
                let base = own.ratios[i];
                step_mult(&mut h.ratios[i], up, 0.02, 0.5, 2.0);
                if base > 0.05 && own.ratios[..gears].iter().all(|&r| r > 0.05) {
                    let mut k = h.ratios[i];
                    if i > 0 {
                        let upper = own.ratios[i - 1] * h.ratios[i - 1] / base;
                        if upper > 0.0 {
                            k = k.min(upper);
                        }
                    }
                    if i + 1 < gears {
                        let lower = own.ratios[i + 1] * h.ratios[i + 1] / base;
                        if lower > 0.0 {
                            k = k.max(lower);
                        }
                    }
                    h.ratios[i] = k.clamp(0.5, 2.0);
                }
            }
            HRow::ShiftPoint => {
                let redline = if own.redline > 1000.0 { own.redline } else { 7000.0 };
                let (lo, hi) = handling::shift_point_bounds(redline);
                let stock = if own.shift_point > 0.0 { own.shift_point.clamp(lo, hi) } else { (0.9 * redline).clamp(lo, hi) };
                step_abs(&mut h.shift_point, stock, up, 100.0, lo, hi);
            }
            HRow::TractionBias => step_opt(&mut h.traction_bias, own.traction_bias, up, 0.02),
            HRow::LowSpeedTraction => step_abs(&mut h.low_speed_traction_loss, own.low_speed_traction_loss, up, 0.05, 0.0, 3.0),
            HRow::TravelUpFront => step_abs(&mut h.travel_up_front, own.travel_up_cm[0], up, 0.5, 1.0, 60.0),
            HRow::TravelUpRear => step_abs(&mut h.travel_up_rear, own.travel_up_cm[1], up, 0.5, 1.0, 60.0),
            HRow::TravelDownFront => step_abs(&mut h.travel_down_front, own.travel_down_cm[0], up, 0.5, -60.0, -0.5),
            HRow::TravelDownRear => step_abs(&mut h.travel_down_rear, own.travel_down_cm[1], up, 0.5, -60.0, -0.5),
            HRow::ComLong => step_abs(&mut h.com_long, own.com_long_cm, up, 1.0, -100.0, 100.0),
            HRow::ComHeight => step_abs(&mut h.com_height, own.com_height_cm, up, 1.0, -100.0, 100.0),
            HRow::ShiftUp => step_abs(&mut h.shift_up_delay, own.shift_up_ms, up, 10.0, 0.0, 1000.0),
            HRow::ShiftDown => step_abs(&mut h.shift_down_delay, own.shift_down_ms, up, 10.0, 0.0, 1000.0),
            HRow::InertiaX => step_abs(&mut h.inertia[0], own.inertia[0], up, 0.05, 0.1, 5.0),
            HRow::InertiaY => step_abs(&mut h.inertia[1], own.inertia[1], up, 0.05, 0.1, 5.0),
            HRow::InertiaZ => step_abs(&mut h.inertia[2], own.inertia[2], up, 0.05, 0.1, 5.0),
            HRow::Gear(_) | HRow::DrivePreset => {}
        }
    });
}

/// A step of a value the game keeps as it is (not a multiplier of the car's own), on a grid of `step`
/// multiples, back on the car's own when the step crosses it or lands within half a step of it. That
/// also covers an own value sitting exactly halfway between two grid points (e.g. 15.5 cm on a 1 cm
/// grid), which used to leave both neighbours off stock so the own value could never be reached again.
fn step_abs(v: &mut Option<f32>, own: f32, up: bool, step: f32, lo: f32, hi: f32) {
    let dir = if up { 1.0 } else { -1.0 };
    let next = match *v {
        None => {
            // Off the own value: the nearest grid point that way, skipping points strictly inside the
            // half-step zone so the first step is a full one.
            let mut g = if up { (own / step).ceil() * step } else { (own / step).floor() * step };
            if (g - own).abs() < 1e-4 {
                g += dir * step;
            }
            while (g - own).abs() < step / 2.0 - 1e-4 {
                g += dir * step;
            }
            g.clamp(lo, hi)
        }
        Some(now) => {
            let g = (((now + dir * step) / step).round() * step).clamp(lo, hi);
            let crosses = (now - own) * (g - own) <= 0.0;
            if crosses || (g - own).abs() < step / 2.0 - 1e-4 {
                *v = None;
                return;
            }
            g
        }
    };
    *v = if (next - own).abs() < 1e-4 { None } else { Some(next) };
}

/// The drive preset the current values match (0: the car's own, 1: rear, 2: all wheels, 3: front, 4: values
/// changed by hand), read from the setup so a loaded tune or a manual edit shows what is really set.
fn drive_preset_of(h: &Handling) -> u32 {
    let front = |v: [f32; 4]| h.front_drive == v.map(Some);
    if h.drive_bias.is_none() && h.front_drive.iter().all(Option::is_none) {
        0
    } else if h.drive_bias == Some(0.0) && front([0.0; 4]) {
        1
    } else if h.drive_bias == Some(0.6) && front([0.7, 0.7, 1.0, 0.5]) {
        2
    } else if h.drive_bias == Some(1.0) && front([0.75, 0.75, 1.0, 1.0]) {
        3
    } else {
        4
    }
}

/// What each drive preset writes: the share of drive at the front, and the front axle's drive setup. The
/// game keeps one such setup on every driven axle: a front-drive car carries 0.75 / 0.75 / 1.0 / 1.0, an all
/// wheel car 0.7 / 0.7 / 1.0 / 0.3-0.5, and a car that does not drive its front axle all zeros (2026-12-20
/// dump of eleven cars).
fn apply_preset(p: u32, h: &mut Handling) {
    let (bias, front) = match p {
        1 => (0.0, [0.0; 4]),
        2 => (0.6, [0.7, 0.7, 1.0, 0.5]),
        3 => (1.0, [0.75, 0.75, 1.0, 1.0]),
        _ => {
            h.drive_bias = None;
            h.front_drive = [None; 4];
            return;
        }
    };
    h.drive_bias = Some(bias);
    h.front_drive = front.map(Some);
}

/// A game mod-item row: stock, then the car's available items in the game's own order. Ride height shows
/// the height in cm and tyre width the width in mm when the stock value and the item's change are known;
/// otherwise the item's place in the list.
fn stance_text(kind: usize, item: Option<u32>, own: Option<handling::Stock>) -> (String, bool, f32) {
    let t = lang::t();
    let ramp = crate::bench_route::stance::entries(kind);
    if ramp.is_empty() {
        return (t.na.to_owned(), item.is_some(), -1.0);
    }
    let Some(at) = ramp.iter().position(|&entry| entry == item) else {
        return (t.na.to_owned(), true, -1.0);
    };
    let share = if ramp.len() > 1 { at as f32 / (ramp.len() - 1) as f32 } else { 0.0 };
    if matches!(kind, crate::bench_route::stance::HEIGHT_FRONT | crate::bench_route::stance::HEIGHT_REAR) && ramp.len() == 61 {
        // The ramp sits around stock: -30..-1 cm, stock (0 cm) in the middle, +1..+30 cm.
        let cm = match item {
            None => 0.0,
            Some(_) => at as f32 - 30.0,
        };
        let text = if cm == 0.0 { fill(t.height, &["0"]) } else { fill(t.height, &[&format!("{cm:+.0}")]) };
        return (text, cm != 0.0, ((cm + 30.0) / 60.0).clamp(0.0, 1.0));
    }
    if matches!(kind, crate::bench_route::stance::WHEEL_WIDTH_FRONT | crate::bench_route::stance::WHEEL_WIDTH_REAR) {
        let stock_m = own.map_or(0.0, |o| {
            if kind == crate::bench_route::stance::WHEEL_WIDTH_FRONT { o.tyre_width_front } else { o.tyre_width_rear }
        });
        if stock_m > 0.0 {
            let stock_mm = stock_m * 1000.0;
            let (text, changed) = match item {
                None => (format!("{stock_mm:.0} MM"), false),
                Some(v) => match crate::bench_route::stance::width_delta(v) {
                    Some(delta) => {
                        let new_mm = (stock_m + delta) * 1000.0;
                        (format!("{stock_mm:.0}  >  {new_mm:.0} MM"), true)
                    }
                    None => return rank_text(&ramp, at, item, share),
                },
            };
            return (text, changed, share);
        }
    }
    rank_text(&ramp, at, item, share)
}

/// The item's place in the car's list: stock, or "rank / items".
fn rank_text(ramp: &[Option<u32>], at: usize, item: Option<u32>, share: f32) -> (String, bool, f32) {
    let t = lang::t();
    match item {
        None => (t.stock.to_owned(), false, share),
        Some(_) => {
            let items = ramp.iter().filter(|entry| entry.is_some()).count();
            let rank = ramp[..=at].iter().filter(|entry| entry.is_some()).count();
            (format!("{rank} / {items}"), true, share)
        }
    }
}

fn split(front: f32) -> String {
    let t = lang::t();
    let f = (front * 100.0).round() as u32;
    match f {
        0 => t.rwd.to_owned(),
        100 => t.fwd.to_owned(),
        _ => fill(t.awd, &[&f.to_string(), &(100 - f).to_string()]),
    }
}

/// Where `v` sits between the ends the row's steps clamp to (0: the lowest, 1: the highest).
fn share(v: f32, lo: f32, hi: f32) -> f32 {
    ((v - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// A row showing one of the game's own values: the value, whether it is set, and its bar.
fn abs_text(v: Option<f32>, own: f32, lo: f32, hi: f32) -> (String, bool, f32) {
    let now = v.unwrap_or(own);
    (format!("{now:.2}"), v.is_some(), share(now, lo, hi))
}

/// An absolute row with a real unit: stock, or stock > new, and its bar.
fn abs_value(v: Option<f32>, stock: f32, unit: &str, decimals: usize, lo: f32, hi: f32) -> (String, bool, f32) {
    let now = v.unwrap_or(stock);
    let changed = v.is_some();
    let fmt = |x: f32| match decimals {
        0 => format!("{x:.0}"),
        1 => format!("{x:.1}"),
        _ => format!("{x:.2}"),
    };
    let suffix = if unit.is_empty() { String::new() } else { format!(" {unit}") };
    let text = if changed {
        format!("{}  >  {}{suffix}", fmt(stock), fmt(now))
    } else {
        format!("{}{suffix}", fmt(stock))
    };
    (text, changed, share(now, lo, hi))
}

/// A signed cm row (centre of mass): stock, or stock > new, with a plus sign.
fn signed_cm(v: Option<f32>, stock: f32, lo: f32, hi: f32) -> (String, bool, f32) {
    let now = v.unwrap_or(stock);
    let changed = v.is_some();
    let fmt = |x: f32| format!("{x:+.1} CM");
    let text = if changed { format!("{}  >  {}", fmt(stock), fmt(now)) } else { fmt(stock) };
    (text, changed, share(now, lo, hi))
}

/// A handling row's text, whether it differs from stock, and its bar (0 to 1; below 0 none).
pub fn handling_text(row: HRow, s: &Setup) -> (String, bool, f32) {
    let t = lang::t();
    let own = handling::stock();
    let h = &s.h;
    // A multiplier row: its value, whether it differs from the car's own, and where it sits on its scale.
    let mult = |v: f32, lo: f32, hi: f32| (format!("x{v:.2}"), (v - 1.0).abs() > 1e-3, share(v, lo, hi));
    match row {
        HRow::GripFront => mult(h.grip_front, 0.3, 3.0),
        HRow::GripRear => mult(h.grip_rear, 0.3, 3.0),
        HRow::TractionBias => {
            let v = h.traction_bias.or(own.map(|o| o.traction_bias)).unwrap_or(0.5);
            (fill(t.bias_front, &[&format!("{:.0}", v * 100.0)]), h.traction_bias.is_some(), v.clamp(0.0, 1.0))
        }
        HRow::LowSpeedTraction => match own {
            Some(o) => abs_value(h.low_speed_traction_loss, o.low_speed_traction_loss, "", 2, 0.0, 3.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::TravelUpFront => match own {
            Some(o) => abs_value(h.travel_up_front, o.travel_up_cm[0], "CM", 1, 1.0, 60.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::TravelUpRear => match own {
            Some(o) => abs_value(h.travel_up_rear, o.travel_up_cm[1], "CM", 1, 1.0, 60.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::TravelDownFront => match own {
            Some(o) => abs_value(h.travel_down_front, o.travel_down_cm[0], "CM", 1, -60.0, -0.5),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::TravelDownRear => match own {
            Some(o) => abs_value(h.travel_down_rear, o.travel_down_cm[1], "CM", 1, -60.0, -0.5),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::ComLong => match own {
            Some(o) => signed_cm(h.com_long, o.com_long_cm, -100.0, 100.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::ComHeight => match own {
            Some(o) => signed_cm(h.com_height, o.com_height_cm, -100.0, 100.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::ShiftUp => match own {
            Some(o) => abs_value(h.shift_up_delay, o.shift_up_ms, "MS", 0, 0.0, 1000.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::ShiftDown => match own {
            Some(o) => abs_value(h.shift_down_delay, o.shift_down_ms, "MS", 0, 0.0, 1000.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::InertiaX => match own {
            Some(o) => abs_value(h.inertia[0], o.inertia[0], "", 2, 0.1, 5.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::InertiaY => match own {
            Some(o) => abs_value(h.inertia[1], o.inertia[1], "", 2, 0.1, 5.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::InertiaZ => match own {
            Some(o) => abs_value(h.inertia[2], o.inertia[2], "", 2, 0.1, 5.0),
            None => (t.get_in_a_car.to_owned(), false, -1.0),
        },
        HRow::Steer => match own {
            Some(o) if o.steer_deg > 0.0 => (
                if (h.steer - 1.0).abs() > 1e-3 {
                    fill(t.steer_change, &[&format!("{:.0}", o.steer_deg), &format!("{:.0}", o.steer_deg * h.steer)])
                } else {
                    fill(t.steer, &[&format!("{:.0}", o.steer_deg)])
                },
                (h.steer - 1.0).abs() > 1e-3,
                share(h.steer, 0.5, 2.0),
            ),
            _ => mult(h.steer, 0.5, 2.0),
        },
        HRow::Brake => mult(h.brake, 0.2, 5.0),
        HRow::Handbrake => mult(h.handbrake, 0.2, 5.0),
        HRow::BrakeBias => {
            let v = h.brake_bias.or(own.map(|o| o.brake_bias)).unwrap_or(0.5);
            (fill(t.bias_front, &[&format!("{:.0}", v * 100.0)]), h.brake_bias.is_some(), v.clamp(0.0, 1.0))
        }
        HRow::DriveBias => {
            let v = h.drive_bias.or(own.map(|o| o.drive_bias.max(0.0))).unwrap_or(0.0);
            (split(v), h.drive_bias.is_some(), v.clamp(0.0, 1.0))
        }
        HRow::DrivePreset => {
            let p = drive_preset_of(h);
            let text = if p < 4 { t.preset[p as usize] } else { t.preset_custom };
            (text.to_owned(), p != 0, (p as f32 / 3.0).min(1.0))
        }
        HRow::FrontCoupling => abs_text(h.front_drive[0], own.map_or(0.0, |o| o.front_drive[0]), 0.0, 3.0),
        HRow::FrontPreload => abs_text(h.front_drive[1], own.map_or(0.0, |o| o.front_drive[1]), 0.0, 3.0),
        HRow::FrontLock => abs_text(h.front_drive[2], own.map_or(0.0, |o| o.front_drive[2]), 0.0, 2.0),
        HRow::FrontAxle => abs_text(h.front_drive[3], own.map_or(0.0, |o| o.front_drive[3]), 0.0, 1.0),
        HRow::DriveGripFront => mult(h.drive_grip_front, 0.0, 3.0),
        HRow::DriveGripRear => mult(h.drive_grip_rear, 0.0, 3.0),
        HRow::HeightFront => stance_text(crate::bench_route::stance::HEIGHT_FRONT, s.stance[crate::bench_route::stance::HEIGHT_FRONT], own),
        HRow::HeightRear => stance_text(crate::bench_route::stance::HEIGHT_REAR, s.stance[crate::bench_route::stance::HEIGHT_REAR], own),
        HRow::BumpFront => mult(h.bump_front, 0.1, 10.0),
        HRow::BumpRear => mult(h.bump_rear, 0.1, 10.0),
        HRow::ReboundFront => mult(h.rebound_front, 0.1, 10.0),
        HRow::ReboundRear => mult(h.rebound_rear, 0.1, 10.0),
        HRow::SpringAFront => mult(h.spring_a_front, 0.0, 10.0),
        HRow::SpringARear => mult(h.spring_a_rear, 0.0, 10.0),
        HRow::SpringBFront => mult(h.spring_b_front, 0.0, 10.0),
        HRow::SpringBRear => mult(h.spring_b_rear, 0.0, 10.0),
        HRow::Mass => match own {
            Some(o) if o.mass_kg > 0.0 => (
                if (h.mass - 1.0).abs() > 1e-3 {
                    fill(t.mass_change, &[&format!("{:.0}", o.mass_kg), &format!("{:.0}", o.mass_kg * h.mass)])
                } else {
                    fill(t.mass, &[&format!("{:.0}", o.mass_kg)])
                },
                (h.mass - 1.0).abs() > 1e-3,
                share(h.mass, 0.5, 2.0),
            ),
            _ => mult(h.mass, 0.5, 2.0),
        },
        HRow::DownforceFront => mult(h.downforce_front, 0.0, 5.0),
        HRow::DownforceRear => mult(h.downforce_rear, 0.0, 5.0),
        HRow::Drag => mult(h.drag, 0.0, 30.0),
        HRow::FinalDrive => match own {
            Some(o) if o.final_drive > 0.0 => {
                let base = o.final_drive;
                let now = base * h.final_drive;
                let changed = (h.final_drive - 1.0).abs() > 1e-3;
                let text = if changed { format!("{base:.2}  >  {now:.2}") } else { format!("{base:.2}") };
                (text, changed, share(h.final_drive, 0.6, 1.6))
            }
            _ => mult(h.final_drive, 0.6, 1.6),
        },
        HRow::Gear(i) => {
            let Some(o) = own else { return (t.get_in_a_car.to_owned(), false, -1.0) };
            // A gear the car does not have has nothing to show or to change.
            if o.gears as usize <= i {
                return (t.na.to_owned(), false, -1.0);
            }
            let stock = o.ratios[i];
            if stock <= 0.0 {
                return (t.no_gearbox_yet.to_owned(), false, -1.0);
            }
            let k = h.ratios[i];
            // What the gearbox is written with: the car's own ratio, the final drive, then this multiplier.
            let base = stock * h.final_drive;
            let text = if (k - 1.0).abs() > 1e-3 {
                format!("{base:.2}  >  {:.2}", base * k)
            } else {
                format!("{base:.2}")
            };
            (text, (k - 1.0).abs() > 1e-3, share(k, 0.5, 2.0))
        }
        HRow::ShiftPoint => {
            let Some(o) = own else { return (t.get_in_a_car.to_owned(), false, -1.0) };
            let redline = if o.redline > 1000.0 { o.redline } else { 7000.0 };
            let (lo, hi) = handling::shift_point_bounds(redline);
            let stock = if o.shift_point > 0.0 { o.shift_point.clamp(lo, hi) } else { (0.9 * redline).clamp(lo, hi) };
            let set = h.shift_point;
            let now = set.unwrap_or(stock);
            let text = if set.is_some() {
                format!("{stock:.0}  >  {now:.0} RPM")
            } else {
                format!("{stock:.0} RPM")
            };
            (text, set.is_some(), share(now, lo, hi))
        }
    }
}

/// A free stance row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WRow {
    CamberFront,
    CamberRear,
    TrackFront,
    TrackRear,
    WidthFront,
    WidthRear,
}

impl WRow {
    pub fn label(self) -> &'static str {
        let t = lang::t();
        match self {
            WRow::CamberFront | WRow::TrackFront | WRow::WidthFront => t.sub_front,
            WRow::CamberRear | WRow::TrackRear | WRow::WidthRear => t.sub_rear,
        }
    }
}

fn step_to(v: &mut f32, up: bool, step: f32, lo: f32, hi: f32) {
    *v = (((*v + if up { step } else { -step }) / step).round() * step).clamp(lo, hi);
}

pub fn step_wheels(row: WRow, up: bool) {
    change(|s| {
        let w = &mut s.wheels;
        let stance = &mut s.stance;
        match row {
            WRow::CamberFront => step_to(&mut w.camber_front, up, 0.5, -15.0, 15.0),
            WRow::CamberRear => step_to(&mut w.camber_rear, up, 0.5, -15.0, 15.0),
            WRow::TrackFront => step_to(&mut w.track_front, up, 0.005, -0.10, 0.25),
            WRow::TrackRear => step_to(&mut w.track_rear, up, 0.005, -0.10, 0.25),
            WRow::WidthFront => {
                let kind = crate::bench_route::stance::WHEEL_WIDTH_FRONT;
                stance[kind] = crate::bench_route::stance::step(kind, stance[kind], up);
            }
            WRow::WidthRear => {
                let kind = crate::bench_route::stance::WHEEL_WIDTH_REAR;
                stance[kind] = crate::bench_route::stance::step(kind, stance[kind], up);
            }
        }
    });
}

pub fn wheels_text(row: WRow, s: &Setup) -> (String, bool, f32) {
    let w = &s.wheels;
    let t = lang::t();
    let own = handling::stock();
    let deg = |v: f32| (if v.abs() < 1e-3 { t.stock.to_owned() } else { fill(t.steer, &[&format!("{v:+.1}")]) }, v.abs() >= 1e-3, (v + 15.0) / 30.0);
    let cm = |v: f32| {
        let c = v * 100.0;
        (if c.abs() < 0.05 { t.stock.to_owned() } else { fill(t.height, &[&format!("{c:+.1}")]) }, c.abs() >= 0.05, (v + 0.10) / 0.35)
    };
    match row {
        WRow::CamberFront => deg(w.camber_front),
        WRow::CamberRear => deg(w.camber_rear),
        WRow::TrackFront => cm(w.track_front),
        WRow::TrackRear => cm(w.track_rear),
        WRow::WidthFront => {
            let kind = crate::bench_route::stance::WHEEL_WIDTH_FRONT;
            stance_text(kind, s.stance[kind], own)
        }
        WRow::WidthRear => {
            let kind = crate::bench_route::stance::WHEEL_WIDTH_REAR;
            stance_text(kind, s.stance[kind], own)
        }
    }
}

pub fn step_volume(up: bool) {
    change(|s| s.volume = (s.volume + if up { 1.0 } else { -1.0 }).clamp(0.0, 12.0));
}

pub fn volume_text(s: &Setup) -> (String, bool, f32) {
    let t = lang::t();
    if s.volume <= 0.0 {
        (t.stock.to_owned(), false, 0.0)
    } else {
        (fill(t.volume, &[&format!("{:.0}", s.volume)]), true, s.volume / 12.0)
    }
}

pub fn set_engine_sound(engine: Option<u32>) {
    change(|s| s.engine = engine);
}

pub fn step_cam(up: bool) {
    change(|s| s.cam = if up { (s.cam + 1).min(5) } else { s.cam.saturating_sub(1) });
}

pub fn cam_text(s: &Setup) -> (String, bool, f32) {
    let t = lang::t();
    (t.cam[s.cam.min(5) as usize].to_owned(), s.cam > 0, s.cam as f32 / 5.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_own_value_between_grid_points_is_reachable_again() {
        // Stock 15.5 cm on a 1 cm grid: the grid neighbours 15 and 16 are half a step away and step
        // back to stock, so the stock value is not left unreachable.
        let mut v = None;
        step_abs(&mut v, 15.5, true, 1.0, -100.0, 100.0);
        assert_eq!(v, Some(16.0));
        step_abs(&mut v, 15.5, true, 1.0, -100.0, 100.0);
        assert_eq!(v, Some(17.0));
        step_abs(&mut v, 15.5, false, 1.0, -100.0, 100.0);
        assert_eq!(v, Some(16.0));
        step_abs(&mut v, 15.5, false, 1.0, -100.0, 100.0);
        assert_eq!(v, None);
        step_abs(&mut v, 15.5, false, 1.0, -100.0, 100.0);
        assert_eq!(v, Some(15.0));
        step_abs(&mut v, 15.5, true, 1.0, -100.0, 100.0);
        assert_eq!(v, None);
        // An aligned stock keeps its grid and steps back to stock.
        let mut w = None;
        step_abs(&mut w, 0.7, true, 0.05, 0.0, 3.0);
        assert!((w.unwrap() - 0.75).abs() < 1e-4);
        step_abs(&mut w, 0.7, false, 0.05, 0.0, 3.0);
        assert_eq!(w, None);
        step_abs(&mut w, 0.7, false, 0.05, 0.0, 3.0);
        assert!((w.unwrap() - 0.65).abs() < 1e-4);
        // A stock strictly inside the half-step zone still steps a full step and comes back.
        let mut b = None;
        step_abs(&mut b, 0.62, true, 0.05, 0.0, 1.0);
        assert!((b.unwrap() - 0.65).abs() < 1e-4);
        step_abs(&mut b, 0.62, false, 0.05, 0.0, 1.0);
        assert_eq!(b, None);
        step_abs(&mut b, 0.62, false, 0.05, 0.0, 1.0);
        assert!((b.unwrap() - 0.55).abs() < 1e-4);
    }

    #[test]
    fn a_setup_round_trips_through_the_saved_fields() {
        let mut s = STOCK;
        s.hp = Some(450.0);
        // With an hp target the multiplier is the fallback for a car whose stock is unreadable.
        s.mult = 1.25;
        s.top_add = 20;
        s.h.grip_front = 1.15;
        s.h.grip_rear = 0.85;
        s.h.drive_bias = Some(0.65);
        s.h.final_drive = 0.8;
        s.h.ratios[0] = 1.2;
        s.h.shift_point = Some(5600.0);
        s.h.traction_bias = Some(0.4);
        s.h.low_speed_traction_loss = Some(0.5);
        s.h.travel_up_front = Some(12.0);
        s.h.com_long = Some(-3.0);
        s.h.inertia[0] = Some(1.2);
        s.h.shift_up_delay = Some(120.0);
        s.wheels.camber_front = -2.5;
        s.wheels.track_front = 0.015;
        s.volume = 3.0;
        s.engine = Some(0x1234_abcd);
        s.cam = 2;
        s.stance[7] = Some(0x5dab_d1fe);
        let line = setup_fields(&s);
        assert!(line.contains("mult=1.25"), "the multiplier is saved beside an hp target as the fallback");
        let parsed = parse_setup(&mut line.split_whitespace());
        assert_eq!(parsed, s);
        // Without a stock horsepower reading the multiplier is what is saved.
        let mut m = STOCK;
        m.mult = 1.25;
        let line = setup_fields(&m);
        assert!(line.contains("mult=1.25"));
        assert_eq!(parse_setup(&mut line.split_whitespace()), m);
    }

    #[test]
    fn the_fallback_multiplier_is_not_compared_with_an_hp_target() {
        let mut a = STOCK;
        a.hp = Some(450.0);
        a.mult = 1.25;
        let mut b = a;
        b.mult = 1.0;
        assert_eq!(canonical_preset(&a), canonical_preset(&b));
        assert_eq!(canonical_preset(&a).mult, 1.0);
        let mut c = STOCK;
        c.mult = 1.25;
        assert_eq!(canonical_preset(&c).mult, 1.25);
    }

    #[test]
    fn the_old_per_car_abs_bias_folds_into_one_global_value() {
        let line = "0x0000000000000001 hp=450 mult=1.25 absb=0.600 top=0";
        assert_eq!(legacy_abs_bias(line), Some(0.6));
        assert_eq!(legacy_abs_bias("0x0000000000000001 hp=450"), None);
        assert_eq!(legacy_abs_bias("0x1 hp=450 absb=abc"), None);
        assert_eq!(legacy_abs_bias("0x1 absb=2.5"), Some(1.0));
        assert!((legacy_abs_bias_value(&[0.6, 0.4, 0.6]) - 0.6).abs() < 1e-6);
        assert!((legacy_abs_bias_value(&[0.3, 0.7]) - 0.3).abs() < 1e-6);
    }

    #[test]
    fn preset_names_encode_and_stay_unique() {
        let name = "Stage 1 - Grip";
        assert_eq!(decode_name(&encode_name(name)).as_deref(), Some(name));
        let list = vec![
            Preset { name: "Stage 1".to_owned(), setup: STOCK },
            Preset { name: "stage 1 (2)".to_owned(), setup: STOCK },
        ];
        assert_eq!(unique_name(&list, "stage 1", None), "stage 1 (3)");
        assert_eq!(unique_name(&list, "stage 1", Some(0)), "stage 1");
        assert_eq!(unique_name(&list, "stage 1", Some(1)), "stage 1 (2)");
        assert_eq!(clean_name("  a\nb  "), "ab");
        assert_eq!(clean_name(&"x".repeat(100)).chars().count(), PRESET_NAME_MAX);
    }

    #[test]
    fn a_preset_line_round_trips_without_the_volume() {
        let model = 0x4892_be1f_9e76_de37u64;
        let mut s = STOCK;
        s.hp = Some(450.0);
        s.h.shift_up_delay = Some(120.0);
        s.h.final_drive = 0.8;
        s.volume = 5.0;
        s.stance[7] = Some(0x5dab_d1fe);
        let fields = preset_fields(&s);
        assert!(!fields.contains("vol="), "a preset does not carry the car's volume");
        let line = format!("preset {model:#018x} name={} {} # {}\n", encode_name("Stage 1"), fields, "Stage 1");
        let (got_model, preset) = parse_preset_line(&line).expect("parsed");
        assert_eq!(got_model, model);
        assert_eq!(preset.name, "Stage 1");
        assert_eq!(preset.setup.volume, 0.0);
        assert_eq!(preset.setup, canonical_preset(&s));
        // Stepping float noise away from a stored value still matches the preset.
        let mut noisy = s;
        noisy.h.final_drive = 0.800_000_1;
        assert_eq!(preset.setup, canonical_preset(&noisy));
    }
}
