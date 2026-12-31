//! The driving speedometer: two HUD layouts in the picture's bottom-right corner, inspired by
//! Forza Horizon's HUD -- the Analogue dial (thin RPM arc, lit redline numbers, magenta gear ring,
//! short white needle, tall condensed speed digits) and the Digital panel (slanted gear box, tall
//! speed digits, slanted RPM rail with its magenta redline zone). Picked in Settings; Analogue is
//! the default, then Digital, then Off.
//!
//! The script tick publishes the telemetry snapshot and the game's visibility checks (`bench_route`);
//! this module only reads them, builds the FUI layer at about 30 Hz and hands it to `fui`'s HUD slot.
//! HUD digits and letters are Archivo Italic (the 1 and 4 from Noto Sans Italic), the analogue
//! assist badges are upright Archivo Bold turned letter by letter along the arc, and the digital
//! assist labels are a bolder Archivo Italic; all are under the SIL Open Font License and drawn
//! from the atlas with a drawn drop shadow, while the RPM numbers use Fira Sans Condensed. The
//! dial, needle, ring, rail and gear plates are our own materials in `fui.hlsl` and plain boxes.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::bench_route::HudTelemetry;
use crate::fstyle::with_alpha;
use crate::fui::{Align, Face, Item, Layer, Slot};

const MPH_PER_MPS: f32 = 2.236_936;
const MAGENTA: [f32; 4] = [1.0, 0.0, 136.0 / 255.0, 1.0];
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// The FH6 HUD's assist light cyan.
const ASSIST_CYAN: [f32; 4] = [56.0 / 255.0, 232.0 / 255.0, 248.0 / 255.0, 1.0];
const MARGIN: f32 = 28.0;

/// One driving assist as the HUD shows it: whether its badge is enabled and whether it is lit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AssistState {
    pub on: bool,
    pub active: bool,
}

/// The three FH6 assist badges: ABS, Launch Control and Traction Control (shown as TCR).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Assists {
    pub abs: AssistState,
    pub lc: AssistState,
    pub tcr: AssistState,
}

impl Assists {
    #[cfg(test)]
    pub fn all_idle() -> Self {
        Self {
            abs: AssistState { on: true, active: false },
            lc: AssistState { on: true, active: false },
            tcr: AssistState { on: true, active: false },
        }
    }
}

/// Current assist badges: whether each assist is switched on (Settings > Assists) and whether it
/// is acting right now. ABS is lit while the game's native ABS is clamping a wheel (the probe in
/// `abs_probe`); its badge follows the ABS switch like TCR and LC do. Under the debug build
/// HORIZON_ASSIST_HIDE=lc,tcr hides badges and HORIZON_ASSIST_FORCE=abs,lc,tcr lights them, for
/// checking the layouts.
fn assists() -> Assists {
    let abs_on = crate::bench_route::assists::abs_enabled();
    let a = Assists {
        abs: AssistState { on: abs_on, active: abs_on && crate::bench_route::abs_active() },
        lc: AssistState { on: crate::bench_route::assists::lc_enabled(), active: crate::bench_route::assists::lc_active() },
        tcr: AssistState { on: crate::bench_route::assists::tcr_enabled(), active: crate::bench_route::assists::tcr_active() },
    };
    #[cfg(feature = "debug")]
    let a = {
        let mut a = a;
        let (hide, force) = assist_overrides();
        if hide & 1 != 0 { a.abs.on = false; }
        if hide & 2 != 0 { a.lc.on = false; }
        if hide & 4 != 0 { a.tcr.on = false; }
        if force & 1 != 0 && a.abs.on { a.abs.active = true; }
        if force & 2 != 0 && a.lc.on { a.lc.active = true; }
        if force & 4 != 0 && a.tcr.on { a.tcr.active = true; }
        a
    };
    a
}

#[cfg(feature = "debug")]
fn assist_overrides() -> (u8, u8) {
    use std::sync::OnceLock;
    static OVERRIDES: OnceLock<(u8, u8)> = OnceLock::new();
    *OVERRIDES.get_or_init(|| {
        let parse = |name: &str| {
            let mut mask = 0u8;
            if let Ok(v) = std::env::var(name) {
                for part in v.split(',') {
                    match part.trim().to_ascii_lowercase().as_str() {
                        "abs" => mask |= 1,
                        "lc" => mask |= 2,
                        "tcr" | "tcs" | "tc" => mask |= 4,
                        _ => {}
                    }
                }
            }
            mask
        };
        (parse("HORIZON_ASSIST_HIDE"), parse("HORIZON_ASSIST_FORCE"))
    })
}
/// How long the gauge takes to fade in and out (seconds), keeping its last values while it goes.
const FADE_SECS: f32 = 0.15;

/// Where the speedometer may be moved from its corner, in 1080-line units: horizontal positive to
/// the right, vertical positive down (negative moves it away from the corner).
pub const OFFSET_X_MIN: i32 = -1600;
pub const OFFSET_X_MAX: i32 = 24;
pub const OFFSET_Y_MIN: i32 = -800;
pub const OFFSET_Y_MAX: i32 = 24;
pub const OFFSET_STEP: i32 = 8;
/// The gauge's size, in percent of its designed size.
pub const SIZE_MIN: u32 = 80;
pub const SIZE_MAX: u32 = 150;
pub const SIZE_STEP: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Style {
    Analogue = 0,
    Digital = 1,
    Off = 2,
}

impl Style {
    pub fn code(self) -> &'static str {
        match self {
            Style::Analogue => "analogue",
            Style::Digital => "digital",
            Style::Off => "off",
        }
    }

    pub fn from_code(code: &str) -> Option<Style> {
        match code.trim().to_ascii_lowercase().as_str() {
            "analogue" | "analog" => Some(Style::Analogue),
            "digital" => Some(Style::Digital),
            "off" | "none" => Some(Style::Off),
            _ => None,
        }
    }

    /// The style after (or before) this one: Analogue -> Digital -> Off -> Analogue.
    pub fn cycle(self, up: bool) -> Style {
        match (self, up) {
            (Style::Analogue, true) => Style::Digital,
            (Style::Digital, true) => Style::Off,
            (Style::Off, true) => Style::Analogue,
            (Style::Analogue, false) => Style::Off,
            (Style::Digital, false) => Style::Analogue,
            (Style::Off, false) => Style::Digital,
        }
    }
}

static STYLE: AtomicU8 = AtomicU8::new(Style::Analogue as u8);
static OFFSET_X: AtomicI32 = AtomicI32::new(0);
static OFFSET_Y: AtomicI32 = AtomicI32::new(0);
static SIZE: AtomicU32 = AtomicU32::new(100);

pub fn style() -> Style {
    match STYLE.load(Ordering::Relaxed) {
        1 => Style::Digital,
        2 => Style::Off,
        _ => Style::Analogue,
    }
}

pub fn set_style(style: Style) {
    STYLE.store(style as u8, Ordering::Relaxed);
}

pub fn offset_x() -> i32 {
    OFFSET_X.load(Ordering::Relaxed)
}

pub fn set_offset_x(v: i32) {
    OFFSET_X.store(v.clamp(OFFSET_X_MIN, OFFSET_X_MAX), Ordering::Relaxed);
}

pub fn step_offset_x(up: bool) {
    set_offset_x(offset_x() + if up { OFFSET_STEP } else { -OFFSET_STEP });
}

pub fn offset_y() -> i32 {
    OFFSET_Y.load(Ordering::Relaxed)
}

pub fn set_offset_y(v: i32) {
    OFFSET_Y.store(v.clamp(OFFSET_Y_MIN, OFFSET_Y_MAX), Ordering::Relaxed);
}

pub fn step_offset_y(up: bool) {
    set_offset_y(offset_y() + if up { OFFSET_STEP } else { -OFFSET_STEP });
}

/// The design height the offsets are stored relative to (a 1080-line screen): saved as fractions of it,
/// the layout stays the same at any resolution.
pub const REFERENCE_HEIGHT: f32 = 1080.0;

pub fn offset_x_normalized() -> f32 {
    offset_x() as f32 / REFERENCE_HEIGHT
}

pub fn offset_y_normalized() -> f32 {
    offset_y() as f32 / REFERENCE_HEIGHT
}

pub fn set_offset_x_normalized(v: f32) {
    if v.is_finite() {
        set_offset_x((v * REFERENCE_HEIGHT).round() as i32);
    }
}

pub fn set_offset_y_normalized(v: f32) {
    if v.is_finite() {
        set_offset_y((v * REFERENCE_HEIGHT).round() as i32);
    }
}

pub fn size_percent() -> u32 {
    SIZE.load(Ordering::Relaxed)
}

pub fn set_size_percent(v: u32) {
    SIZE.store(v.clamp(SIZE_MIN, SIZE_MAX), Ordering::Relaxed);
}

pub fn step_size(up: bool) {
    let v = size_percent();
    set_size_percent(if up { v.saturating_add(SIZE_STEP) } else { v.saturating_sub(SIZE_STEP) });
}

/// The gauge's own box in 1080-line units from the bottom-right corner: (left, top, right, bottom).
fn box_bounds(style: Style) -> Option<(f32, f32, f32, f32)> {
    match style {
        Style::Analogue => Some((-(288.0 + MARGIN), -(288.0 + MARGIN), -MARGIN, -MARGIN)),
        // The Digital panel's tallest glyph (a 140-high speed digit) tops out about 162.5 px
        // above the screen bottom; the 160 px design box leaves a strip of empty space above it,
        // so using the box top would lift the native UI 25 px too far.
        Style::Digital => Some((-(302.0 + MARGIN) - 14.5, -163.0, -MARGIN, -MARGIN)),
        Style::Off => None,
    }
}


struct State {
    shown: bool,
    style: Style,
    last: Option<Instant>,
    last_build: Option<Instant>,
    speed: f32,
    rpm: f32,
    prev_needle: Option<f32>,
    /// The layer as last handed to the interface: kept to fade it out when it goes.
    layer: Option<Layer>,
    /// Fade-out progress: 1 fully shown, 0 gone.
    fade: f32,
    fade_last: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    shown: false,
    style: Style::Off,
    last: None,
    last_build: None,
    speed: 0.0,
    rpm: 0.0,
    prev_needle: None,
    layer: None,
    fade: 1.0,
    fade_last: None,
});

/// Whether the gauge is on screen now (including its fade-out); written by [`frame`], read by the
/// script tick's UI reserve.
static DRAWN: AtomicBool = AtomicBool::new(false);

/// Whether the gauge was on screen at its last frame (including its fade-out).
#[cfg(feature = "debug")]
pub fn is_drawn() -> bool {
    DRAWN.load(Ordering::Relaxed)
}

/// The distance from the screen's bottom to the top of the gauge, in 1080-line pixels, while it is
/// shown; 0 when it is off or hidden. Used to lift the game's own bottom-right UI above it.
pub fn reserve_top_px() -> f32 {
    let style = style();
    // Follow the game's live visibility, not the overlay's fade-out: keeping the native UI lifted
    // while a blocking HUD (weapon wheel, phone, map) replaces the driving picture leaves it at a
    // stale height for the whole fade.
    if style == Style::Off || !crate::bench_route::hud_visible() || !crate::bench_route::in_vehicle() {
        return 0.0;
    }
    let Some((_, bt, _, bb)) = box_bounds(style) else { return 0.0 };
    let scale = size_percent() as f32 / 100.0;
    let dy = (offset_y() as f32).clamp(-1080.0 - bt * scale, -bb * scale);
    -(dy + bt * scale)
}

/// One look, once a presented frame: keeps the HUD layer in step with the telemetry and visibility.
pub fn frame() {
    let style = style();
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let tel = (style != Style::Off
        && crate::bench_route::hud_visible()
        && crate::bench_route::in_vehicle())
    .then(crate::bench_route::hud_telemetry)
    .flatten();
    let Some(tel) = tel else {
        fade_out(&mut st);
        return;
    };
    let now = Instant::now();
    // Coming on screen: fade in from nothing, and a return starts clean, with no jump from the
    // frozen values of a fade-out.
    if !st.shown {
        st.fade = 0.0;
        st.fade_last = Some(now);
        st.last = None;
        st.last_build = None;
    }
    if let Some(at) = st.last_build
        && now.duration_since(at) < Duration::from_millis(33)
    {
        return;
    }
    st.last_build = Some(now);
    // Advance the fade-in; a fade-out cut short fades back in from where it stood.
    if st.fade < 1.0 {
        let step = st.fade_last.map_or(0.0, |at| now.duration_since(at).as_secs_f32().clamp(0.0, 0.1));
        st.fade = (st.fade + step / FADE_SECS).min(1.0);
        st.fade_last = Some(now);
    } else {
        st.fade_last = None;
    }
    let dt = st.last.map_or(0.0, |at| now.duration_since(at).as_secs_f32().clamp(0.0, 0.1));
    st.last = Some(now);
    let target_speed = tel.speed_mps.clamp(0.0, 500.0);
    let target_rpm = tel.rpm.clamp(0.0, 40000.0);
    let reset = st.style != style || dt <= 0.0;
    if reset {
        st.speed = target_speed;
        st.rpm = target_rpm;
        st.prev_needle = None;
    } else {
        let ks = 1.0 - (-dt / 0.10).exp();
        let kr = 1.0 - (-dt / 0.055).exp();
        st.speed += (target_speed - st.speed) * ks;
        st.rpm += (target_rpm - st.rpm) * kr;
    }
    st.style = style;
    let scale = size_percent() as f32 / 100.0;
    let Some((bl, bt, br, bb)) = box_bounds(style) else {
        hide(&mut st);
        return;
    };
    // The output's size in 1080-line units; before the first present is seen, assume 16:9.
    let out = crate::fui::output_size().unwrap_or([1920, 1080]);
    let k0 = out[1] as f32 / 1080.0;
    let screen_w = out[0] as f32 / k0;
    // The requested offset, clamped so the gauge stays wholly on screen.
    let dx = (offset_x() as f32).clamp(-screen_w - bl * scale, -br * scale);
    let dy = (offset_y() as f32).clamp(-1080.0 - bt * scale, -bb * scale);

    let mut out_items = Vec::with_capacity(48);
    let assists = assists();
    match style {
        Style::Analogue => {
            let angle = analogue(&mut out_items, &tel, st.speed, st.rpm, st.prev_needle, dt, assists);
            st.prev_needle = Some(angle);
        }
        Style::Digital => {
            digital(&mut out_items, &tel, st.speed, st.rpm, assists);
            st.prev_needle = None;
        }
        Style::Off => {}
    }
    let layer = Layer { anchor: [1.0, 1.0], scale, offset: [dx, dy], items: out_items };
    st.layer = Some(layer.clone());
    let mut shown_layer = layer;
    if st.fade < 1.0 {
        crate::fui::fade(&mut shown_layer, st.fade);
    }
    crate::fui::show(Slot::Hud, shown_layer);
    st.shown = true;
    DRAWN.store(true, Ordering::Relaxed);
}

/// Fades the gauge out over [`FADE_SECS`], keeping its last layer (values frozen), then hides it.
fn fade_out(st: &mut State) {
    if !st.shown {
        hide(st);
        return;
    }
    let Some(layer) = st.layer.clone() else {
        hide(st);
        return;
    };
    let now = Instant::now();
    let dt = st.fade_last.map_or(0.0, |at| now.duration_since(at).as_secs_f32().clamp(0.0, 0.1));
    st.fade_last = Some(now);
    st.fade -= dt / FADE_SECS;
    if st.fade <= 0.0 {
        hide(st);
        return;
    }
    let mut faded = layer;
    crate::fui::fade(&mut faded, st.fade);
    crate::fui::show(Slot::Hud, faded);
    // The smoothing starts over when it returns.
    st.last = None;
    st.last_build = None;
}

fn hide(st: &mut State) {
    if st.shown {
        crate::fui::hide(Slot::Hud);
        st.shown = false;
    }
    DRAWN.store(false, Ordering::Relaxed);
    st.layer = None;
    st.fade = 1.0;
    st.fade_last = None;
    st.last = None;
    st.last_build = None;
    st.style = Style::Off;
    st.prev_needle = None;
}

/// A point at `radius` and `angle` (degrees, clockwise in the screen's y-down coordinates).
fn point(cx: f32, cy: f32, radius: f32, angle: f32) -> (f32, f32) {
    let a = angle.to_radians();
    (cx + radius * a.cos(), cy + radius * a.sin())
}

fn gear_text(gear: i32) -> String {
    match gear {
        i if i < 0 => "R".to_owned(),
        0 => "N".to_owned(),
        i => i.to_string(),
    }
}

/// The tachometer ceiling: the redline rounded up to the next 1000 RPM, with a little headroom so
/// the redline arc and magenta zone always show.
fn scale_max_for(redline: f32) -> i32 {
    (((redline + 300.0) / 1000.0).ceil() as i32).clamp(1, 30)
}

/// The three speed digits and how strongly each shows: leading zeroes are dimmed.
fn speed_digits(speed_mps: f32) -> [(char, f32); 3] {
    let mph = (speed_mps * MPH_PER_MPS).round().clamp(0.0, 999.0) as i32;
    let hundreds = mph / 100;
    let tens = (mph / 10) % 10;
    let ones = mph % 10;
    [
        (char::from(b'0' + hundreds as u8), if mph < 100 { 0.16 } else { 1.0 }),
        (char::from(b'0' + tens as u8), if mph < 10 { 0.16 } else { 1.0 }),
        (char::from(b'0' + ones as u8), if mph <= 1 { 0.16 } else { 1.0 }),
    ]
}

/// HUD text: a crisp black drop shadow first (the game's sprites carry one at about a fifth
/// opacity), then the tinted glyphs, squeezed horizontally.
fn hud_text(out: &mut Vec<Item>, x: f32, baseline: f32, size: f32, face: Face, align: Align, colour: [f32; 4], squeeze: f32, shadow: (f32, f32), shadow_alpha: f32, text: impl Into<String>) {
    let s: String = text.into();
    out.push(Item::TextFit {
        x: x + shadow.0,
        y: baseline + shadow.1,
        size,
        face,
        align,
        colour: [0.0, 0.0, 0.0, colour[3] * shadow_alpha],
        text: s.clone(),
        squeeze,
    });
    out.push(Item::TextFit {
        x,
        y: baseline,
        size,
        face,
        align,
        colour,
        text: s,
        squeeze,
    });
}

/// The three speed digits in fixed-width cells right-aligned at `x_right`, `spacing` apart
/// centre to centre, so they do not jitter as the numbers change.
fn speed_row(out: &mut Vec<Item>, x_right: f32, baseline: f32, size: f32, squeeze: f32, spacing: f32, shadow: (f32, f32), shadow_alpha: f32, alpha: f32, speed_mps: f32) {
    let cell = crate::fui::measure(Face::Hud, size, "0") * squeeze;
    let total = cell + spacing * 2.0;
    for (i, (digit, a)) in speed_digits(speed_mps).into_iter().enumerate() {
        let centre = x_right - total + cell * 0.5 + spacing * i as f32;
        hud_text(out, centre, baseline, size, Face::Hud, Align::Centre, with_alpha(WHITE, a * alpha), squeeze, shadow, shadow_alpha, digit.to_string());
    }
}

/// A unit label ("MPH"): the Analogue dial's larger bare letters (right-aligned), or the Digital
/// panel's smaller letters (centred on the label stack's axis) with an underline `(gap,
/// thickness)` below them.
fn unit_label(out: &mut Vec<Item>, x: f32, baseline: f32, label: &str, size: f32, face: Face, align: Align, alpha: f32, underline: Option<(f32, f32)>) {
    let w = crate::fui::measure(face, size, label);
    if let Some((gap, thickness)) = underline {
        let (ux, uw) = match align {
            Align::Right => (x - w, w),
            Align::Centre => (x - w / 2.0, w - 0.75),
            Align::Left => (x, w),
        };
        out.push(Item::Box {
            x: ux,
            y: baseline + gap,
            w: uw,
            h: thickness,
            slant: 0.0,
            top: with_alpha(WHITE, alpha),
            bottom: with_alpha(WHITE, alpha),
        });
    }
    out.push(Item::Text {
        x: x + 2.0,
        y: baseline + 2.0,
        size,
        face,
        align,
        colour: [0.0, 0.0, 0.0, alpha * 0.18],
        text: label.to_owned(),
    });
    out.push(Item::Text {
        x,
        y: baseline,
        size,
        face,
        align,
        colour: with_alpha(WHITE, alpha),
        text: label.to_owned(),
    });
}

/// The three FH6 assist wedges above the gear ring: LC, TCR, ABS left to right, only the enabled
/// ones shown and re-centred; an active one gets the cyan rim and a white label.
///
/// Geometry and colours are taken from the FH6 reference with the black display underneath
/// factored out: the fill is a white (or cyan when active) overlay fading toward the inner radius,
/// not an opaque dark plate.
fn analog_assists(out: &mut Vec<Item>, ox: f32, oy: f32, assists: &Assists) {
    let entries = [("LC", assists.lc), ("TCR", assists.tcr), ("ABS", assists.abs)];
    let shown: Vec<(&str, AssistState)> = entries.iter().copied().filter(|(_, s)| s.on).collect();
    let n = shown.len();
    if n == 0 {
        return;
    }
    let cx = ox + 144.0;
    let cy = oy + 144.0;
    // 51..82 of the 144-unit radius, 37.5 degrees wide with a 2.5 degree gap (40 degree pitch).
    let r_in = 51.0 / 144.0;
    let r_out = 82.2 / 144.0;
    let pitch = 40.0f32;
    let half = 18.75f32;
    let norm = |deg: f32| {
        let mut d = deg % 360.0;
        if d > 180.0 {
            d -= 360.0;
        }
        d
    };
    for (i, (label, state)) in shown.iter().enumerate() {
        let offset = (i as f32 - (n as f32 - 1.0) / 2.0) * pitch;
        let center_deg = 270.0 + offset;
        let a0 = norm(center_deg - half);
        let a1 = norm(center_deg + half);
        let (fill_top, fill_bottom) = if state.active {
            (with_alpha(ASSIST_CYAN, 0.21), with_alpha(ASSIST_CYAN, 0.01))
        } else {
            (with_alpha(WHITE, 0.12), with_alpha(WHITE, 0.0))
        };
        out.push(Item::Wedge {
            x: ox,
            y: oy,
            size: 288.0,
            inner: r_in,
            outer: r_out,
            a0,
            a1,
            top: fill_top,
            bottom: fill_bottom,
            border: 0.0,
        });
        if state.active {
            let edge = with_alpha(ASSIST_CYAN, 0.82);
            out.push(Item::Wedge {
                x: ox,
                y: oy,
                size: 288.0,
                inner: r_in,
                outer: r_out,
                a0,
                a1,
                top: edge,
                bottom: edge,
                border: 2.0,
            });
        }
        // The label follows the wedge's arc: each letter sits at its own point on the circle and
        // turns with the tangent there (so T leans left, C stays upright, R leans right), rather
        // than the whole word being rotated as one rigid run.
        let size = 13.6f32;
        let radius = 68.35f32;
        let tracking = 0.3f32;
        let alpha = if state.active { 1.0 } else { 0.29 };
        let letters: Vec<char> = label.chars().collect();
        let advances: Vec<f32> = letters.iter().map(|c| crate::fui::measure(Face::Assist, size, &c.to_string())).collect();
        let total: f32 = advances.iter().sum::<f32>() + tracking * (letters.len().saturating_sub(1)) as f32;
        let mut pen = -total / 2.0;
        for (ch, advance) in letters.iter().zip(advances.iter()) {
            let along = pen + advance / 2.0;
            let theta = center_deg + (along / radius).to_degrees();
            let (tx, ty) = point(cx, cy, radius, theta);
            let base = ty + 0.36 * size;
            let angle = theta - 270.0;
            out.push(Item::TextRot {
                x: tx + 0.7,
                y: base + 0.7,
                size,
                face: Face::Assist,
                align: Align::Centre,
                colour: [0.0, 0.0, 0.0, alpha * 0.30],
                text: ch.to_string(),
                squeeze: 1.0,
                angle,
            });
            out.push(Item::TextRot {
                x: tx,
                y: base,
                size,
                face: Face::Assist,
                align: Align::Centre,
                colour: with_alpha(WHITE, alpha),
                text: ch.to_string(),
                squeeze: 1.0,
                angle,
            });
            pen += advance + tracking;
        }
    }
}

/// The Digital panel's right-hand label stack: the unit on top, then the enabled assists in
/// ABS, LC, TCR order; the active one gets the cyan label and slanted teal plate with its
/// bottom and right cyan edges.
fn digital_assists(out: &mut Vec<Item>, ox: f32, oy: f32, assists: &Assists) {
    let entries = [("ABS", assists.abs), ("LC", assists.lc), ("TCR", assists.tcr)];
    let shown: Vec<(&str, AssistState)> = entries.iter().copied().filter(|(_, s)| s.on).collect();
    let n = shown.len();
    // The stack is bottom-aligned just above the RPM rail: the lowest badge keeps the same
    // baseline and the unit label moves down as badges are turned off, as in the reference.
    // The stack is bottom-aligned and sits down-left so that, with a badge lit, the plate's
    // slanted bottom line meets the right edge of the RPM rail.
    let bottom = oy + 125.75;
    let spacing = 19.85f32;
    let unit_gap = 22.85f32;
    let unit_y = if n > 0 { bottom - (n as f32 - 1.0) * spacing - unit_gap } else { bottom };
    // The labels are centred on an oblique axis (the italic slant of the stack), so a row sits
    // further right the higher it is; the bottom row's centre sits just clear of the speed digits.
    let slant = 0.1821f32;
    let axis = |baseline: f32| ox + 266.75 + slant * (bottom - baseline);
    let unit_size = 22.1f32;
    unit_label(out, axis(unit_y), unit_y, "MPH", unit_size, Face::Hud, Align::Centre, 0.282, Some((2.75, 2.2)));
    for (i, (label, state)) in shown.iter().enumerate() {
        let baseline = bottom - (n - 1 - i) as f32 * spacing;
        let cx = axis(baseline);
        let size = 16.25f32;
        let w = crate::fui::measure(Face::AssistItalic, size, label);
        if state.active {
            // A faint teal plate that deepens toward the bottom, a bottom bar ramping from
            // transparent at the left to cyan at the right, and a short right-hand accent rising
            // from the bottom-right corner.
            let bw = w + 8.1;
            let bh = 18.0;
            let by = baseline - 12.4;
            let bx = cx - 1.5 - bw / 2.0;
            out.push(Item::Box {
                x: bx,
                y: by,
                w: bw,
                h: bh,
                slant: slant * bh,
                top: with_alpha(ASSIST_CYAN, 0.03),
                bottom: with_alpha(ASSIST_CYAN, 0.28),
            });
            let bar_h = 1.8f32;
            let slices = 14;
            for s in 0..slices {
                let t = (s as f32 + 0.5) / slices as f32;
                let colour = with_alpha(ASSIST_CYAN, 0.72 * t);
                out.push(Item::Box {
                    x: bx + bw * s as f32 / slices as f32,
                    y: by + bh - bar_h,
                    w: bw / slices as f32,
                    h: bar_h,
                    slant: 0.0,
                    top: colour,
                    bottom: colour,
                });
            }
            let acc_w = 1.1f32;
            let acc_h = 6.4f32;
            let edge = with_alpha(ASSIST_CYAN, 0.78);
            out.push(Item::Box {
                x: bx + bw - acc_w + 0.5,
                y: by + bh - acc_h,
                w: acc_w,
                h: acc_h,
                slant: slant * acc_h,
                top: edge,
                bottom: edge,
            });
        }
        let colour = if state.active {
            with_alpha(ASSIST_CYAN, 1.0)
        } else {
            with_alpha(WHITE, 0.282)
        };
        out.push(Item::TextFit {
            x: cx,
            y: baseline,
            size,
            face: Face::AssistItalic,
            align: Align::Centre,
            colour,
            text: (*label).to_owned(),
            squeeze: 1.0,
        });
    }
}

/// The Analogue dial, laid out in a 288x288 box. Returns the needle angle.
fn analogue(out: &mut Vec<Item>, tel: &HudTelemetry, speed_mps: f32, rpm: f32, prev_angle: Option<f32>, dt: f32, assists: Assists) -> f32 {
    let r = 144.0f32;
    let ox = -(288.0 + MARGIN);
    let oy = -(288.0 + MARGIN);
    let cx = ox + 144.0;
    let cy = oy + 144.0;
    let redline = tel.redline.clamp(1000.0, 25000.0);
    let scale_max = scale_max_for(redline);
    let scale_max_rpm = scale_max as f32 * 1000.0;
    let rpm = rpm.clamp(0.0, scale_max_rpm);
    let start = 120.0f32;
    let sweep = 240.0f32;
    let angle_of = |v: f32| start + sweep * (v / scale_max_rpm).clamp(0.0, 1.0);
    let step = sweep / scale_max as f32;

    // The gauge material: segmented ring, redline arc, notches and the radial shade.
    out.push(Item::AnalogGauge {
        x: ox,
        y: oy,
        size: 288.0,
        redline: (redline / scale_max_rpm).clamp(0.0, 1.0),
        dash: 1000.0 / scale_max_rpm,
        opacity: 1.0,
    });

    // RPM numbers at radius 126, lit magenta past the redline once the needle passes them.
    for v in 0..=scale_max {
        let a = start + v as f32 * step;
        let (nx, ny) = point(cx, cy, 0.875 * r, a);
        let is_red = v as f32 * 1000.0 >= redline - 0.01;
        let colour = if is_red {
            let lit = rpm >= v as f32 * 1000.0;
            with_alpha(MAGENTA, if lit { 205.0 / 255.0 } else { 1.0 })
        } else {
            with_alpha(WHITE, 102.0 / 255.0)
        };
        hud_text(out, nx, ny + 3.2, 15.4, Face::Text, Align::Centre, colour, 0.92, (1.2, 1.2), 0.13, v.to_string());
    }

    // The assist wedges sit behind the needle and the gear ring, like the FH6 HUD.
    analog_assists(out, ox, oy, &assists);

    // The gear at the centre: a thin ring (white at 30%, turning magenta at the engine's redline,
    // not the up-shift point) with the digit standing in it.
    let at_redline = tel.gear > 0 && rpm >= redline - 20.0;
    let gear = gear_text(tel.gear);
    let (ring_colour, gear_colour) = if at_redline {
        (MAGENTA, MAGENTA)
    } else {
        (with_alpha(WHITE, 0.30), WHITE)
    };
    out.push(Item::Ring {
        x: cx - 35.0,
        y: cy - 35.0,
        size: 70.0,
        inner: 0.872,
        outer: 0.957,
        glow: 0.0,
        strength: 0.0,
        colour: ring_colour,
        glow_colour: MAGENTA,
    });
    hud_text(out, cx, cy + 17.0, 49.5, Face::Hud, Align::Centre, gear_colour, 1.0, (2.0, 2.0), 0.18, gear);

    // The short white needle with its own shutter blur (the motion shadow).
    let angle = angle_of(rpm);
    let blur = match prev_angle {
        Some(prev) if dt > 0.001 && dt < 0.25 => {
            let delta = angle - prev;
            (-(delta / sweep) * 4.0 * (1.0 / 30.0) / dt).clamp(-0.65, 0.65)
        }
        _ => 0.0,
    };
    out.push(Item::AnalogNeedle {
        x: ox,
        y: oy,
        size: 288.0,
        angle: angle.to_radians(),
        blur,
        opacity: 1.0,
    });

    // The speed digits at the bottom-right of the box, with the unit label above them.
    speed_row(out, ox + 272.8, oy + 281.7, 123.5, 1.015, 56.0, (2.2, 2.2), 0.20, 1.0, speed_mps);
    unit_label(out, ox + 284.0, oy + 181.0, "MPH", 29.7, Face::Hud, Align::Right, 0.50, None);
    angle
}

/// The Digital panel, laid out in a 302x160 box.
fn digital(out: &mut Vec<Item>, tel: &HudTelemetry, speed_mps: f32, rpm: f32, assists: Assists) {
    let ox = -(302.0 + MARGIN);
    let oy = -(160.0 + MARGIN);
    let redline = tel.redline.clamp(1000.0, 25000.0);
    let scale_max_rpm = scale_max_for(redline) as f32 * 1000.0;
    let rpm = rpm.clamp(0.0, scale_max_rpm);
    // The plate turns magenta at the engine's redline, not at the up-shift point.
    let at_redline = tel.gear > 0 && rpm >= redline - 20.0;
    let gear = gear_text(tel.gear);
    let (tint, gear_colour) = if at_redline {
        (MAGENTA, MAGENTA)
    } else {
        (WHITE, WHITE)
    };

    // The slanted gear plate: a faint fill that deepens toward the bottom, a bottom bar and a
    // short accent on the bottom-right corner.
    let (px, py, pw, ph, slant) = (ox + 1.5, oy + 76.75, 50.5, 53.0, 10.0);
    out.push(Item::Box {
        x: px,
        y: py,
        w: pw,
        h: ph,
        slant,
        top: with_alpha(tint, 0.035),
        bottom: with_alpha(tint, 0.27),
    });
    let bar = 2.5;
    let bar_top_right = px + pw + slant * bar / ph;
    // The bar and the corner accent sit over the fill: their alpha makes the combined result 56%.
    let accent_alpha = (0.56 - 0.27) / (1.0 - 0.27);
    out.push(Item::Box {
        x: px,
        y: py + ph - bar,
        w: pw,
        h: bar,
        slant: slant * bar / ph,
        top: with_alpha(tint, accent_alpha),
        bottom: with_alpha(tint, accent_alpha),
    });
    let accent_h = 6.0;
    out.push(Item::Box {
        x: bar_top_right - 2.2,
        y: py + ph - bar - accent_h,
        w: 2.2,
        h: accent_h,
        slant: slant * accent_h / ph,
        top: with_alpha(tint, accent_alpha),
        bottom: with_alpha(tint, accent_alpha),
    });
    hud_text(out, ox + 32.5, oy + 120.5, 71.0, Face::Hud, Align::Centre, gear_colour, 1.0, (1.5, 1.5), 0.19, gear);

    // The three tall speed digits.
    speed_row(out, ox + 251.5, oy + 128.0, 140.0, 1.02, 60.0, (2.5, 2.5), 0.20, 0.80, speed_mps);

    // The unit and assist labels run down the right side, between the digits and the rail.
    digital_assists(out, ox, oy, &assists);

    // The RPM rail material: gradient track, magenta redline zone, marker, halo and glow.
    // Its 302x24 box is 14.5 px left of the content box.
    out.push(Item::DigitalGauge {
        x: ox - 14.5,
        y: oy + 129.0,
        w: 302.0,
        h: 24.0,
        current: (rpm / scale_max_rpm).clamp(0.0, 1.0),
        redline: (redline / scale_max_rpm).clamp(0.0, 1.0),
        opacity: 1.0,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_style_cycles_in_the_asked_order() {
        assert_eq!(Style::Analogue.cycle(true), Style::Digital);
        assert_eq!(Style::Digital.cycle(true), Style::Off);
        assert_eq!(Style::Off.cycle(true), Style::Analogue);
        assert_eq!(Style::Analogue.cycle(false), Style::Off);
        assert_eq!(Style::from_code("digital"), Some(Style::Digital));
        assert_eq!(Style::from_code("analogue"), Some(Style::Analogue));
        assert_eq!(Style::from_code("off"), Some(Style::Off));
        assert_eq!(Style::from_code("bogus"), None);
        assert_eq!(Style::Analogue.code(), "analogue");
        assert_eq!(Style::Digital.code(), "digital");
        assert_eq!(Style::Off.code(), "off");
    }

    #[test]
    fn gears_show_r_n_or_the_number() {
        assert_eq!(gear_text(-1), "R");
        assert_eq!(gear_text(0), "N");
        assert_eq!(gear_text(4), "4");
    }

    #[test]
    fn leading_speed_digits_are_dimmed() {
        let d = speed_digits(74.0 / MPH_PER_MPS);
        assert_eq!(d[0], ('0', 0.16));
        assert_eq!(d[1], ('7', 1.0));
        assert_eq!(d[2], ('4', 1.0));
        let d = speed_digits(224.0 / MPH_PER_MPS);
        assert_eq!(d[0], ('2', 1.0));
        assert_eq!(d[2], ('4', 1.0));
    }

    #[test]
    fn both_gauges_build() {
        let tel = HudTelemetry { speed_mps: 42.0, rpm: 5200.0, redline: 7000.0, gear: 3 };
        let mut analogue_items = Vec::new();
        analogue(&mut analogue_items, &tel, 42.0, 5200.0, None, 0.0, Assists::all_idle());
        assert!(analogue_items.len() > 8 && analogue_items.len() < 80, "{}", analogue_items.len());
        let mut digital_items = Vec::new();
        digital(&mut digital_items, &tel, 42.0, 5200.0, Assists::all_idle());
        assert!(digital_items.len() > 8 && digital_items.len() < 60, "{}", digital_items.len());
        for gear in [-1, 0, 1] {
            let tel = HudTelemetry { gear, ..tel };
            let mut out = Vec::new();
            analogue(&mut out, &tel, 0.0, 0.0, None, 0.0, Assists::all_idle());
            digital(&mut out, &tel, 0.0, 0.0, Assists::all_idle());
            assert!(!out.is_empty());
        }
    }

    #[test]
    fn assist_badges_follow_enabled_and_active_states() {
        let tel = HudTelemetry { speed_mps: 42.0, rpm: 5200.0, redline: 7000.0, gear: 3 };
        let mut out = Vec::new();
        analogue(&mut out, &tel, 42.0, 5200.0, None, 0.0, Assists::all_idle());
        let rot: Vec<&str> = out
            .iter()
            .filter_map(|i| match i {
                Item::TextRot { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(rot, ["L", "L", "C", "C", "T", "T", "C", "C", "R", "R", "A", "A", "B", "B", "S", "S"]);
        assert_eq!(out.iter().filter(|i| matches!(i, Item::Wedge { border: 0.0, .. })).count(), 3);
        assert_eq!(out.iter().filter(|i| matches!(i, Item::Wedge { border, .. } if *border > 0.0)).count(), 0);
        let abs_on = Assists {
            abs: AssistState { on: true, active: true },
            lc: AssistState { on: true, active: false },
            tcr: AssistState { on: true, active: false },
        };
        let mut out = Vec::new();
        analogue(&mut out, &tel, 42.0, 5200.0, None, 0.0, abs_on);
        assert_eq!(out.iter().filter(|i| matches!(i, Item::Wedge { border, .. } if *border > 0.0)).count(), 1);
        let abs_only = Assists {
            abs: AssistState { on: true, active: true },
            lc: AssistState { on: false, active: false },
            tcr: AssistState { on: false, active: false },
        };
        let mut out = Vec::new();
        digital(&mut out, &tel, 42.0, 5200.0, abs_only);
        let texts: Vec<&str> = out
            .iter()
            .filter_map(|i| match i {
                Item::Text { text, .. } | Item::TextFit { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"ABS") && !texts.contains(&"LC") && !texts.contains(&"TCR"));
        let mut out = Vec::new();
        digital(&mut out, &tel, 42.0, 5200.0, Assists::all_idle());
        let texts: Vec<&str> = out
            .iter()
            .filter_map(|i| match i {
                Item::Text { text, .. } | Item::TextFit { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(texts.contains(&"ABS") && texts.contains(&"LC") && texts.contains(&"TCR"));
    }

    #[test]
    fn the_gear_turns_red_at_the_redline() {
        let below = HudTelemetry { speed_mps: 0.0, rpm: 6800.0, redline: 7000.0, gear: 3 };
        let at = HudTelemetry { rpm: 7000.0, ..below };
        let has = |items: &[Item], colour: [f32; 4]| {
            items.iter().any(|i| matches!(i, Item::TextFit { text, colour: c, .. } if text == "3" && *c == colour))
        };
        let mut out = Vec::new();
        analogue(&mut out, &below, 0.0, 6800.0, None, 0.0, Assists::all_idle());
        assert!(has(&out, WHITE) && !has(&out, MAGENTA));
        let mut out = Vec::new();
        analogue(&mut out, &at, 0.0, 7000.0, None, 0.0, Assists::all_idle());
        assert!(has(&out, MAGENTA) && !has(&out, WHITE));
        let mut out = Vec::new();
        digital(&mut out, &below, 0.0, 6800.0, Assists::all_idle());
        assert!(has(&out, WHITE) && !has(&out, MAGENTA));
        let mut out = Vec::new();
        digital(&mut out, &at, 0.0, 7000.0, Assists::all_idle());
        assert!(has(&out, MAGENTA) && !has(&out, WHITE));
    }

    #[test]
    #[ignore]
    fn dump_preview_items() {
        let Ok(path) = std::env::var("HORIZON_PREVIEW_JSON") else { return };
        let idle = Assists::all_idle();
        let abs_on = Assists {
            abs: AssistState { on: true, active: true },
            lc: AssistState { on: false, active: false },
            tcr: AssistState { on: false, active: false },
        };
        let all_on = Assists {
            abs: AssistState { on: true, active: true },
            lc: AssistState { on: true, active: true },
            tcr: AssistState { on: true, active: true },
        };
        let lc_abs = Assists {
            abs: AssistState { on: true, active: false },
            lc: AssistState { on: true, active: false },
            tcr: AssistState { on: false, active: false },
        };
        let abs_only = Assists {
            abs: AssistState { on: true, active: false },
            lc: AssistState { on: false, active: false },
            tcr: AssistState { on: false, active: false },
        };
        let none = Assists {
            abs: AssistState { on: false, active: false },
            lc: AssistState { on: false, active: false },
            tcr: AssistState { on: false, active: false },
        };
        let states: Vec<(&str, Style, HudTelemetry, f32, f32, Option<f32>, Assists)> = vec![
            (
                "validate_analog",
                Style::Analogue,
                HudTelemetry { speed_mps: 0.0, rpm: 0.0, redline: 7000.0, gear: 1 },
                0.0,
                0.0,
                None,
                none,
            ),
            (
                "validate_digital",
                Style::Digital,
                HudTelemetry { speed_mps: 46.0 / MPH_PER_MPS, rpm: 2800.0, redline: 7000.0, gear: 2 },
                46.0 / MPH_PER_MPS,
                2800.0,
                None,
                none,
            ),
            (
                "analogue",
                Style::Analogue,
                HudTelemetry { speed_mps: 74.0 / MPH_PER_MPS, rpm: 9400.0, redline: 9200.0, gear: 1 },
                74.0 / MPH_PER_MPS,
                9400.0,
                None,
                idle,
            ),
            (
                "digital",
                Style::Digital,
                HudTelemetry { speed_mps: 224.0 / MPH_PER_MPS, rpm: 7800.0, redline: 7200.0, gear: 3 },
                224.0 / MPH_PER_MPS,
                7800.0,
                None,
                idle,
            ),
            (
                "analogue_2",
                Style::Analogue,
                HudTelemetry { speed_mps: 74.0 / MPH_PER_MPS, rpm: 9400.0, redline: 9200.0, gear: 1 },
                74.0 / MPH_PER_MPS,
                9400.0,
                None,
                lc_abs,
            ),
            (
                "analogue_1",
                Style::Analogue,
                HudTelemetry { speed_mps: 74.0 / MPH_PER_MPS, rpm: 9400.0, redline: 9200.0, gear: 1 },
                74.0 / MPH_PER_MPS,
                9400.0,
                None,
                abs_only,
            ),
            (
                "analogue_low",
                Style::Analogue,
                HudTelemetry { speed_mps: 24.0 / MPH_PER_MPS, rpm: 1800.0, redline: 7000.0, gear: 2 },
                24.0 / MPH_PER_MPS,
                1800.0,
                None,
                abs_on,
            ),
            (
                "digital_2",
                Style::Digital,
                HudTelemetry { speed_mps: 224.0 / MPH_PER_MPS, rpm: 7800.0, redline: 7200.0, gear: 3 },
                224.0 / MPH_PER_MPS,
                7800.0,
                None,
                lc_abs,
            ),
            (
                "digital_1",
                Style::Digital,
                HudTelemetry { speed_mps: 224.0 / MPH_PER_MPS, rpm: 7800.0, redline: 7200.0, gear: 3 },
                224.0 / MPH_PER_MPS,
                7800.0,
                None,
                abs_only,
            ),
            (
                "digital_abs",
                Style::Digital,
                HudTelemetry { speed_mps: 224.0 / MPH_PER_MPS, rpm: 7800.0, redline: 7200.0, gear: 3 },
                224.0 / MPH_PER_MPS,
                7800.0,
                None,
                abs_on,
            ),
            (
                "analogue_all_on",
                Style::Analogue,
                HudTelemetry { speed_mps: 74.0 / MPH_PER_MPS, rpm: 9400.0, redline: 9200.0, gear: 1 },
                74.0 / MPH_PER_MPS,
                9400.0,
                None,
                all_on,
            ),
            (
                "digital_all_on",
                Style::Digital,
                HudTelemetry { speed_mps: 224.0 / MPH_PER_MPS, rpm: 7800.0, redline: 7200.0, gear: 3 },
                224.0 / MPH_PER_MPS,
                7800.0,
                None,
                all_on,
            ),
        ];
        let (ow, oh) = (2560.0f32, 1440.0f32);
        let k = oh / 1080.0;
        let mut json = String::from("[\n");
        for (i, (name, style, tel, speed, rpm, prev, assists)) in states.into_iter().enumerate() {
            let mut items = Vec::new();
            match style {
                Style::Analogue => {
                    analogue(&mut items, &tel, speed, rpm, prev, 0.0, assists);
                }
                Style::Digital => digital(&mut items, &tel, speed, rpm, assists),
                Style::Off => {}
            }
            if i > 0 {
                json.push_str(",\n");
            }
            json.push_str(&format!("{{\"name\":\"{name}\",\"width\":2560,\"height\":1440,\"items\":["));
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    json.push(',');
                }
                match item {
                    Item::Box { x, y, w, h, slant, top, bottom } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"box\",\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"slant\":{},\"top\":[{},{},{},{}],\"bottom\":[{},{},{},{}]}}",
                            x * k + ow, y * k + oh, w * k, h * k, slant * k,
                            top[0], top[1], top[2], top[3], bottom[0], bottom[1], bottom[2], bottom[3]
                        ));
                    }
                    Item::Line { x0, y0, x1, y1, width, colour, round } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"line\",\"x0\":{},\"y0\":{},\"x1\":{},\"y1\":{},\"width\":{},\"round\":{},\"colour\":[{},{},{},{}]}}",
                            x0 * k + ow, y0 * k + oh, x1 * k + ow, y1 * k + oh, width * k, round * k,
                            colour[0], colour[1], colour[2], colour[3]
                        ));
                    }
                    Item::Text { x, y, size, face, align, colour, text } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"text\",\"x\":{},\"y\":{},\"size\":{},\"face\":{},\"align\":\"{}\",\"colour\":[{},{},{},{}],\"squeeze\":1.0,\"text\":\"{}\"}}",
                            x * k + ow, y * k + oh, size * k, *face as usize, align_name(*align),
                            colour[0], colour[1], colour[2], colour[3], escape(text)
                        ));
                    }
                    Item::TextFit { x, y, size, face, align, colour, text, squeeze } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"text\",\"x\":{},\"y\":{},\"size\":{},\"face\":{},\"align\":\"{}\",\"colour\":[{},{},{},{}],\"squeeze\":{},\"text\":\"{}\"}}",
                            x * k + ow, y * k + oh, size * k, *face as usize, align_name(*align),
                            colour[0], colour[1], colour[2], colour[3], squeeze, escape(text)
                        ));
                    }
                    Item::TextRot { x, y, size, face, align, colour, text, squeeze, angle } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"text_rot\",\"x\":{},\"y\":{},\"size\":{},\"face\":{},\"align\":\"{}\",\"colour\":[{},{},{},{}],\"text\":\"{}\",\"squeeze\":{},\"angle\":{}}}",
                            x * k + ow, y * k + oh, size * k, *face as u8, align_name(*align),
                            colour[0], colour[1], colour[2], colour[3], escape(text), squeeze, angle
                        ));
                    }
                    Item::Wedge { x, y, size, inner, outer, a0, a1, top, bottom, border } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"wedge\",\"x\":{},\"y\":{},\"size\":{},\"inner\":{},\"outer\":{},\"a0\":{},\"a1\":{},\"top\":[{},{},{},{}],\"bottom\":[{},{},{},{}],\"border\":{}}}",
                            x * k + ow, y * k + oh, size * k, inner, outer, a0, a1,
                            top[0], top[1], top[2], top[3], bottom[0], bottom[1], bottom[2], bottom[3], border * k
                        ));
                    }
                    Item::AnalogGauge { x, y, size, redline, dash, .. } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"analog_gauge\",\"x\":{},\"y\":{},\"size\":{},\"redline\":{},\"dash\":{}}}",
                            x * k + ow, y * k + oh, size * k, redline, dash
                        ));
                    }
                    Item::AnalogNeedle { x, y, size, angle, blur, .. } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"analog_needle\",\"x\":{},\"y\":{},\"size\":{},\"angle\":{},\"blur\":{}}}",
                            x * k + ow, y * k + oh, size * k, angle, blur
                        ));
                    }
                    Item::DigitalGauge { x, y, w, h, current, redline, .. } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"digital_gauge\",\"x\":{},\"y\":{},\"w\":{},\"h\":{},\"current\":{},\"redline\":{}}}",
                            x * k + ow, y * k + oh, w * k, h * k, current, redline
                        ));
                    }
                    Item::Ring { x, y, size, inner, outer, glow, strength, colour, glow_colour } => {
                        json.push_str(&format!(
                            "{{\"kind\":\"ring\",\"x\":{},\"y\":{},\"size\":{},\"inner\":{},\"outer\":{},\"glow\":{},\"strength\":{},\"colour\":[{},{},{},{}],\"glow_colour\":[{},{},{},{}]}}",
                            x * k + ow, y * k + oh, size * k, inner, outer, glow, strength,
                            colour[0], colour[1], colour[2], colour[3],
                            glow_colour[0], glow_colour[1], glow_colour[2], glow_colour[3]
                        ));
                    }
                }
            }
            json.push_str("]}");
        }
        json.push_str("\n]\n");
        let _ = std::fs::write(path, json);
    }

    fn align_name(a: Align) -> &'static str {
        match a {
            Align::Left => "left",
            Align::Centre => "centre",
            Align::Right => "right",
        }
    }

    fn escape(s: &str) -> String {
        s.replace('\\', "\\\\").replace('"', "\\\"")
    }

    #[test]
    fn offsets_and_size_step_and_clamp() {
        let (ox, oy, size) = (offset_x(), offset_y(), size_percent());
        set_offset_x(0);
        step_offset_x(true);
        assert_eq!(offset_x(), OFFSET_STEP);
        set_offset_x(OFFSET_X_MIN);
        step_offset_x(false);
        assert_eq!(offset_x(), OFFSET_X_MIN);
        set_offset_y(OFFSET_Y_MAX);
        step_offset_y(true);
        assert_eq!(offset_y(), OFFSET_Y_MAX);
        set_size_percent(100);
        step_size(true);
        assert_eq!(size_percent(), 105);
        set_size_percent(SIZE_MAX);
        step_size(true);
        assert_eq!(size_percent(), SIZE_MAX);
        set_size_percent(SIZE_MIN);
        step_size(false);
        assert_eq!(size_percent(), SIZE_MIN);
        set_offset_x(ox);
        set_offset_y(oy);
        set_size_percent(size);
    }

    #[test]
    fn gauge_boxes_cover_their_drawn_items() {
        let (al, at, ar, ab) = box_bounds(Style::Analogue).unwrap();
        assert_eq!((al, at, ar, ab), (-316.0, -316.0, -28.0, -28.0));
        let (dl, dt, dr, db) = box_bounds(Style::Digital).unwrap();
        assert_eq!((dl, dt, dr, db), (-344.5, -163.0, -28.0, -28.0));
        assert!(box_bounds(Style::Off).is_none());
    }
}
