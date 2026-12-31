//! The transmission section's gear chart: engine RPM against road speed for every forward gear.
//!
//! A gear's road speed is `rpm * 2π/60 * tyre_radius / (gear_ratio * final_drive)`, the same relation the
//! gearbox uses: the gearbox's own ratio (the drivetrain's `fGearRatios`, excluding the final drive) times
//! the final drive, with this tune's multipliers on both. Only 1st gear draws the full band from idle to the
//! up-shift RPM; every later band starts where the previous one ended, at the post-shift RPM the same road
//! speed gives in that gear's lower ratio (the previous end dropped vertically to the current gear's line).
//! A magenta line at the shift RPM truncates every band; the gear under the cursor is magenta, the rest
//! white, and the speed axis stops at 120% of the car's top speed. Each band is one constant-width line
//! (a rounded rectangle from `fstyle::line`), so it stays smooth and costs one item a gear.
//!
//! `draw_power` is the engine chart beside it: torque (N·m) and power (hp) against RPM, drawn from the
//! car's own peak torque and torque curve (scaled by the tune's power multiplier) as PCHIP-smoothed
//! capsule strokes, with the reference chart's legend chips.

use crate::bench_route::handling::Stock;
use crate::fstyle::{line, panel, solid, text, with_alpha, DIM, INK, PINK, WHITE};
use crate::fui::{Align, Face, Item};
use crate::horizon_tune::Setup;

const IDLE_RPM: f32 = 800.0;
const MPH_PER_MPS: f32 = 2.236_936;
const SPEED_AXIS_SHARE: f32 = 1.2;
/// The engine chart's curves and legend chips, the reference chart's exact colours: #E8166A and
/// #FED930.
const TORQUE_RED: [f32; 4] = [232.0 / 255.0, 22.0 / 255.0, 106.0 / 255.0, 1.0];
const POWER_YELLOW: [f32; 4] = [254.0 / 255.0, 217.0 / 255.0, 48.0 / 255.0, 1.0];
/// hp from N·m and RPM: `P = T * rpm / (60 * 745.7 / 2π)`.
const HP_PER_NM_RPM: f32 = 60.0 * 745.699_9 / std::f32::consts::TAU;

#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    /// 0-based forward gear.
    pub gear: usize,
    /// Effective total ratio (gearbox ratio times final drive and this tune's multipliers).
    pub ratio: f32,
    /// Low-RPM end of the drawn band: idle for 1st, post-shift RPM for every later gear.
    pub start_rpm: f32,
    /// Up-shift RPM end of the band.
    pub end_rpm: f32,
    pub start_mph: f32,
    pub end_mph: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub curves: Vec<Curve>,
    pub redline: f32,
    /// The up-shift RPM every band terminates at (the magenta truncation line).
    pub shift_rpm: f32,
    /// The plot's full speed range, MPH: 120% of the car's top speed, or a round number at or above
    /// every curve when the top speed is not known.
    pub max_mph: f32,
    /// The plot's full RPM range.
    pub max_rpm: f32,
}

fn speed_mph(rpm: f32, ratio: f32, radius: f32) -> f32 {
    rpm * std::f32::consts::TAU / 60.0 * radius / ratio * MPH_PER_MPS
}

/// Inverse of [`speed_mph`]: the RPM at which a gear turns a given road speed.
fn rpm_at_speed(mph: f32, ratio: f32, radius: f32) -> f32 {
    mph * ratio / (std::f32::consts::TAU / 60.0 * radius * MPH_PER_MPS)
}

fn round_max(value: f32) -> f32 {
    let step = if value <= 30.0 {
        5.0
    } else if value <= 80.0 {
        10.0
    } else if value <= 200.0 {
        20.0
    } else if value <= 400.0 {
        50.0
    } else {
        100.0
    };
    (value / step).ceil() * step
}

/// Builds the chart from the car's stock values, the current tune and the car's top speed (MPH, the same
/// figure the Top speed row shows); `None` when the data it needs is not known yet.
pub fn build(setup: &Setup, stock: &Stock, top_speed_mph: Option<f32>) -> Option<Chart> {
    let radius = stock.tyre_radius;
    if !radius.is_finite() || !(0.05..=2.0).contains(&radius) {
        return None;
    }
    let final_drive = if stock.final_drive.is_finite() && stock.final_drive > 0.05 {
        stock.final_drive
    } else {
        1.0
    };
    let gears = stock.gears.min(8) as usize;
    if gears == 0 {
        return None;
    }
    let redline = if stock.redline.is_finite() && stock.redline > 1000.0 {
        stock.redline
    } else {
        7000.0
    };
    let (lo, hi) = crate::bench_route::handling::shift_point_bounds(redline);
    let stock_shift = if stock.shift_point.is_finite() && stock.shift_point > 0.0 {
        stock.shift_point
    } else {
        0.9 * redline
    };
    let shift_rpm = setup.h.shift_point.unwrap_or(stock_shift).clamp(lo, hi);
    let mut curves = Vec::with_capacity(gears);
    let mut max_curve_mph = 0.0f32;
    // The speed of the previous gear's up-shift. The next band starts at that same speed, at the
    // RPM the next (lower) ratio turns it: the previous line's end dropped vertically to this line.
    let mut prev_end_mph: Option<f32> = None;
    for gear in 0..gears {
        let base = stock.ratios.get(gear).copied().unwrap_or(0.0);
        let mult = setup.h.ratios.get(gear).copied().unwrap_or(1.0);
        if !base.is_finite() || base <= 0.05 || !mult.is_finite() || mult <= 0.05 {
            continue;
        }
        let ratio = base * final_drive * setup.h.final_drive * mult;
        if !ratio.is_finite() || ratio <= 0.05 {
            continue;
        }
        let end_mph = speed_mph(shift_rpm, ratio, radius);
        if !end_mph.is_finite() || end_mph <= 0.0 {
            continue;
        }
        let (start_rpm, start_mph) = match prev_end_mph {
            Some(prev_speed) => (rpm_at_speed(prev_speed, ratio, radius), prev_speed),
            None => (IDLE_RPM, speed_mph(IDLE_RPM, ratio, radius)),
        };
        if !start_rpm.is_finite() || !start_mph.is_finite() || start_mph >= end_mph {
            continue;
        }
        max_curve_mph = max_curve_mph.max(end_mph);
        curves.push(Curve { gear, ratio, start_rpm, end_rpm: shift_rpm, start_mph, end_mph });
        prev_end_mph = Some(end_mph);
    }
    if curves.is_empty() || max_curve_mph <= 1.0 {
        return None;
    }
    let max_mph = match top_speed_mph {
        Some(top) if top.is_finite() && top > 0.0 => (top * SPEED_AXIS_SHARE).max(1.0),
        _ => round_max(max_curve_mph),
    };
    Some(Chart {
        curves,
        redline,
        shift_rpm,
        max_mph,
        max_rpm: (redline / 1000.0).ceil() * 1000.0,
    })
}

/// Draws the chart in a panel at (x, y, w, h). `highlight` is the gear row under the cursor, if any;
/// `top_speed_mph` is the car's current Top speed (the axis stops at 120% of it).
pub fn draw(
    out: &mut Vec<Item>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    setup: &Setup,
    stock: Option<Stock>,
    top_speed_mph: Option<f32>,
    highlight: Option<usize>,
    title: &str,
    na: &str,
) {
    out.push(panel(x, y, w, h, 0.0));
    out.push(solid(x, y, 5.0, h, 0.0, PINK));
    out.push(text(x + 18.0, y + 32.0, 21.0, Face::Title, Align::Left, WHITE, title.to_owned()));
    let chart = stock.and_then(|stock| build(setup, &stock, top_speed_mph));
    let Some(chart) = chart else {
        out.push(text(
            x + w / 2.0,
            y + h / 2.0 + 12.0,
            22.0,
            Face::Title,
            Align::Centre,
            DIM,
            na.to_owned(),
        ));
        return;
    };
    // Leave room under the title for RPM, and under the plot for the speed numbers and MPH.
    let (px, py, pw, ph) = (x + 62.0, y + 72.0, w - 62.0 - 24.0, h - 72.0 - 44.0);
    let sx = |mph: f32| px + (mph / chart.max_mph).clamp(0.0, 1.0) * pw;
    let sy = |rpm: f32| py + ph - (rpm / chart.max_rpm).clamp(0.0, 1.0) * ph;
    for i in 0..=8 {
        let t = i as f32 / 8.0;
        let gy = py + ph * t;
        out.push(solid(px, gy, pw, 1.0, 0.0, with_alpha(WHITE, 0.09)));
        let gx = px + pw * t;
        out.push(solid(gx, py, 1.0, ph, 0.0, with_alpha(WHITE, 0.09)));
        if i % 2 == 0 {
            out.push(text(
                px - 8.0,
                gy + 5.0,
                14.0,
                Face::Text,
                Align::Right,
                DIM,
                format!("{:.0}", chart.max_rpm * (1.0 - t)),
            ));
            out.push(text(
                gx,
                py + ph + 18.0,
                14.0,
                Face::Text,
                Align::Centre,
                DIM,
                format!("{:.0}", chart.max_mph * t),
            ));
        }
    }
    out.push(text(px, py - 12.0, 14.0, Face::Title, Align::Left, DIM, "RPM".to_owned()));
    out.push(text(px + pw, y + h - 8.0, 14.0, Face::Title, Align::Right, DIM, "MPH".to_owned()));
    // One constant-width line per gear (a rotated rectangle, not a sheared parallelogram). 1st spans
    // idle to the shift point; every later band starts at the previous band's shift speed (the
    // post-shift RPM), so the bands step down like the game's chart. Unselected bands are white; the
    // highlighted one is the signature magenta.
    for curve in &chart.curves {
        if curve.start_mph >= chart.max_mph {
            continue;
        }
        let (end_mph, end_rpm) = if curve.end_mph > chart.max_mph {
            let t = (chart.max_mph - curve.start_mph)
                / (curve.end_mph - curve.start_mph);
            (
                chart.max_mph,
                curve.start_rpm + t * (curve.end_rpm - curve.start_rpm),
            )
        } else {
            (curve.end_mph, curve.end_rpm)
        };
        let is_highlight = highlight == Some(curve.gear);
        let colour = if is_highlight { PINK } else { with_alpha(WHITE, 0.92) };
        let thickness = if is_highlight { 4.0 } else { 2.8 };
        let (x0, y0) = (sx(curve.start_mph), sy(curve.start_rpm));
        let (mut x1, mut y1) = (sx(end_mph).min(px + pw), sy(end_rpm));
        if x1 <= x0 + 0.5 {
            continue;
        }
        // The end cap would poke above the magenta up-shift line: pull the end back along the line
        // until its top corner tucks just under that line's top edge.
        if y0 > y1 {
            let len = ((x1 - x0).powi(2) + (y0 - y1).powi(2)).sqrt();
            if len > 1e-3 {
                let half = thickness * 0.5;
                let desired = sy(chart.shift_rpm) + half * (x1 - x0).abs() / len + 0.5;
                if y1 < desired && desired < y0 {
                    let t = (y0 - desired) / (y0 - y1);
                    x1 = x0 + (x1 - x0) * t;
                    y1 = desired;
                }
            }
        }
        out.push(line(x0, y0, x1, y1, thickness, 1.0, colour));
    }
    // The up-shift RPM line truncates every band, in the signature magenta.
    out.push(solid(px, sy(chart.shift_rpm), pw, 2.5, 0.0, PINK));
}

#[derive(Clone, Debug, PartialEq)]
pub struct PowerChart {
    /// (rpm, torque N·m, power hp) samples from the curve's first point to the redline.
    pub points: Vec<(f32, f32, f32)>,
    pub redline: f32,
    pub peak_torque: f32,
    pub peak_hp: f32,
    pub max_rpm: f32,
    /// The shared Y-axis top: the larger of peak torque (N·m) and peak power (hp), rounded up.
    pub max_scale: f32,
}

fn nice_ceiling(value: f32) -> f32 {
    let raw = (value / 4.0).max(1.0);
    let mag = 10f32.powf(raw.log10().floor());
    let step = if raw / mag >= 5.0 {
        5.0 * mag
    } else if raw / mag >= 2.0 {
        2.0 * mag
    } else {
        mag
    };
    ((value / step).ceil() * step).max(step)
}

/// Builds the torque and power chart from the car's own peak torque and torque curve, scaled by the
/// tune's power multiplier. `None` when the engine data is missing or does not look right.
pub fn build_power(stock: &Stock, scale: f32) -> Option<PowerChart> {
    let n = stock.torque_curve_len as usize;
    if !(stock.peak_torque.is_finite() && stock.peak_torque > 0.0) || n < 2 || n > stock.torque_curve.len() {
        return None;
    }
    let samples = &stock.torque_curve[..n];
    let redline = if stock.redline.is_finite() && stock.redline > 1000.0 {
        stock.redline
    } else {
        samples[n - 1].0
    };
    if !(redline.is_finite() && redline > 0.0) {
        return None;
    }
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let point_at = |rpm: f32, share: f32| {
        let torque = stock.peak_torque * share * scale;
        (rpm, torque, torque * rpm / HP_PER_NM_RPM)
    };
    let mut points: Vec<(f32, f32, f32)> = Vec::with_capacity(n + 1);
    let mut last_share = 0.0f32;
    for &(rpm, share) in samples {
        if rpm > redline {
            if let Some(&(prev_rpm, _, _)) = points.last()
                && rpm > prev_rpm
            {
                let t = ((redline - prev_rpm) / (rpm - prev_rpm)).clamp(0.0, 1.0);
                points.push(point_at(redline, last_share + t * (share - last_share)));
            }
            break;
        }
        last_share = share;
        points.push(point_at(rpm, share));
    }
    if points.is_empty() {
        return None;
    }
    // The game's curve holds its last sample past the curve's end: extend it to the redline.
    if points.last().is_some_and(|&(rpm, _, _)| rpm < redline) {
        points.push(point_at(redline, last_share));
    }
    let peak_torque = points.iter().map(|&(_, torque, _)| torque).fold(0.0f32, f32::max);
    let peak_hp = points.iter().map(|&(_, _, hp)| hp).fold(0.0f32, f32::max);
    if !(peak_hp.is_finite() && peak_hp > 0.0) {
        return None;
    }
    Some(PowerChart {
        points,
        redline,
        peak_torque,
        peak_hp,
        max_rpm: (((redline + 300.0) / 1000.0).ceil() * 1000.0).max(1000.0),
        max_scale: nice_ceiling(peak_torque.max(peak_hp)),
    })
}

/// Monotone cubic Hermite (PCHIP) slopes for samples with strictly increasing x: no overshoot, so
/// the drawn curve passes smoothly through every data point without inventing peaks.
fn pchip_slopes(points: &[(f32, f32)]) -> Vec<f32> {
    let n = points.len();
    if n < 2 {
        return vec![0.0; n];
    }
    let mut h = Vec::with_capacity(n - 1);
    let mut d = Vec::with_capacity(n - 1);
    for w in points.windows(2) {
        let dx = w[1].0 - w[0].0;
        h.push(dx);
        d.push(if dx > 1e-6 { (w[1].1 - w[0].1) / dx } else { 0.0 });
    }
    let mut m = vec![0.0f32; n];
    for i in 1..n - 1 {
        if d[i - 1] * d[i] > 0.0 {
            let w1 = 2.0 * h[i] + h[i - 1];
            let w2 = h[i] + 2.0 * h[i - 1];
            m[i] = (w1 + w2) / (w1 / d[i - 1] + w2 / d[i]);
        }
    }
    let end = |h0: f32, h1: f32, d0: f32, d1: f32| {
        let mut v = ((2.0 * h0 + h1) * d0 - h0 * d1) / (h0 + h1);
        if v * d0 <= 0.0 {
            v = 0.0;
        } else if d0 * d1 <= 0.0 && v.abs() > 3.0 * d0.abs() {
            v = 3.0 * d0;
        }
        v
    };
    if n == 2 {
        m[0] = d[0];
        m[1] = d[0];
    } else {
        m[0] = end(h[0], h[1], d[0], d[1]);
        m[n - 1] = end(h[n - 2], h[n - 3], d[n - 2], d[n - 3]);
    }
    m
}

/// Draws one of the chart's curves (column 1: torque, 2: power) as a smooth constant-width stroke:
/// PCHIP samples through the data, each short segment a round-capped line so joins are round and the
/// thickness never changes with the slope.
fn draw_curve(
    out: &mut Vec<Item>,
    points: &[(f32, f32, f32)],
    column: usize,
    sx: &impl Fn(f32) -> f32,
    sy: &impl Fn(f32) -> f32,
    colour: [f32; 4],
) {
    let thickness = 3.2;
    let half = thickness * 0.5;
    if points.len() < 2 {
        return;
    }
    let torque: Vec<(f32, f32)> = points.iter().map(|&(rpm, torque, _)| (rpm, torque)).collect();
    let slopes = pchip_slopes(&torque);
    let mut prev: Option<(f32, f32)> = None;
    for i in 0..torque.len() - 1 {
        let (x0, y0) = torque[i];
        let (x1, y1) = torque[i + 1];
        if x1 <= x0 {
            continue;
        }
        let dx = x1 - x0;
        let (m0, m1) = (slopes[i], slopes[i + 1]);
        let steps = (((sx(x1) - sx(x0)) / 3.0).ceil() as usize).clamp(2, 64);
        for k in 0..=steps {
            if i > 0 && k == 0 {
                continue;
            }
            let t = k as f32 / steps as f32;
            let t2 = t * t;
            let t3 = t2 * t;
            let rpm = x0 + dx * t;
            let tor = ((2.0 * t3 - 3.0 * t2 + 1.0) * y0
                + (t3 - 2.0 * t2 + t) * dx * m0
                + (-2.0 * t3 + 3.0 * t2) * y1
                + (t3 - t2) * dx * m1)
                .max(0.0);
            let value = if column == 2 { tor * rpm / HP_PER_NM_RPM } else { tor };
            let p = (sx(rpm), sy(value));
            if let Some(q) = prev {
                let ddx = p.0 - q.0;
                let ddy = p.1 - q.1;
                if ddx * ddx + ddy * ddy > 0.04 {
                    out.push(line(q.0, q.1, p.0, p.1, thickness, half, colour));
                    prev = Some(p);
                }
            } else {
                prev = Some(p);
            }
        }
    }
}

/// An RPM axis label in thousands: whole when it is, one decimal otherwise.
fn fmt_rpm_k(rpm_k: f32) -> String {
    if (rpm_k.fract()).abs() < 0.05 {
        format!("{rpm_k:.0}")
    } else {
        format!("{rpm_k:.1}")
    }
}

/// Draws the torque (N·m) and power (hp) against RPM chart in a panel at (x, y, w, h), in the same
/// style as the gear chart: dark panel, pink left bar, title at the top left, subtle grid, and the two
/// reference-coloured legend chips at the top right.
pub fn draw_power(
    out: &mut Vec<Item>,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    stock: Option<Stock>,
    scale: f32,
    title: &str,
    na: &str,
) {
    out.push(panel(x, y, w, h, 0.0));
    out.push(solid(x, y, 5.0, h, 0.0, PINK));
    out.push(text(x + 18.0, y + 32.0, 21.0, Face::Title, Align::Left, WHITE, title.to_owned()));
    let chart = stock.and_then(|stock| build_power(&stock, scale));
    let Some(chart) = chart else {
        out.push(text(
            x + w / 2.0,
            y + h / 2.0 + 12.0,
            22.0,
            Face::Title,
            Align::Centre,
            DIM,
            na.to_owned(),
        ));
        return;
    };
    for (i, (label, colour, ink)) in [("TORQUE (N-m)", TORQUE_RED, WHITE), ("POWER (HP)", POWER_YELLOW, INK)]
        .into_iter()
        .enumerate()
    {
        let size = 13.0;
        let bw = crate::fui::measure(Face::Title, size, label) + 14.0;
        let bx = x + w - 18.0 - bw;
        let by = y + 12.0 + i as f32 * 22.0;
        out.push(solid(bx, by, bw, 18.0, 4.0, colour));
        out.push(text(bx + bw / 2.0, by + 13.0, size, Face::Title, Align::Centre, ink, label));
    }
    let (px, py, pw, ph) = (x + 62.0, y + 72.0, w - 62.0 - 24.0, h - 72.0 - 44.0);
    let sx = |rpm: f32| px + (rpm / chart.max_rpm).clamp(0.0, 1.0) * pw;
    let sy = |v: f32| py + ph - (v / chart.max_scale).clamp(0.0, 1.0) * ph;
    // The grid density is doubled from the earlier 4x4: 8 columns and 8 rows, with a label on every
    // other line.
    for i in 0..=8 {
        let t = i as f32 / 8.0;
        let gy = py + ph * t;
        out.push(solid(px, gy, pw, 1.0, 0.0, with_alpha(WHITE, 0.09)));
        let gx = px + pw * t;
        out.push(solid(gx, py, 1.0, ph, 0.0, with_alpha(WHITE, 0.09)));
        if i % 2 == 0 {
            out.push(text(
                px - 8.0,
                gy + 5.0,
                14.0,
                Face::Text,
                Align::Right,
                DIM,
                format!("{:.0}", chart.max_scale * (1.0 - t)),
            ));
            out.push(text(
                gx,
                py + ph + 18.0,
                14.0,
                Face::Text,
                Align::Centre,
                DIM,
                fmt_rpm_k(chart.max_rpm * t / 1000.0),
            ));
        }
    }
    out.push(text(px, py - 12.0, 14.0, Face::Title, Align::Left, DIM, "N-m / HP".to_owned()));
    out.push(text(px + pw, y + h - 8.0, 14.0, Face::Title, Align::Right, DIM, "RPM (x1000)".to_owned()));
    draw_curve(out, &chart.points, 1, &sx, &sy, TORQUE_RED);
    draw_curve(out, &chart.points, 2, &sx, &sy, POWER_YELLOW);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::horizon_tune::STOCK as SETUP_STOCK;

    fn stock() -> Stock {
        Stock {
            gears: 6,
            ratios: [2.98, 1.80, 1.27, 1.00, 0.85, 0.68, 0.0, 0.0],
            redline: 6400.0,
            shift_point: 6000.0,
            final_drive: 3.5,
            tyre_radius: 0.3925,
            ..Stock::default()
        }
    }

    #[test]
    fn a_gear_line_ends_at_the_shift_point() {
        let setup = SETUP_STOCK;
        let chart = build(&setup, &stock(), None).expect("chart");
        assert_eq!(chart.curves.len(), 6);
        assert!((chart.shift_rpm - 6000.0).abs() < 0.01);
        let first = &chart.curves[0];
        let expected = 6000.0 * std::f32::consts::TAU / 60.0 * 0.3925 / (2.98 * 3.5) * MPH_PER_MPS;
        assert!((first.end_mph - expected).abs() < 0.01, "{} vs {expected}", first.end_mph);
        assert!((first.end_rpm - 6000.0).abs() < 0.01);
        assert!((first.start_rpm - IDLE_RPM).abs() < 0.01);
        let top = &chart.curves[5];
        assert!((top.end_rpm - 6000.0).abs() < 0.01);
        assert!(chart.max_mph >= top.end_mph);
        assert_eq!(chart.max_rpm, 7000.0);
    }

    #[test]
    fn later_gears_start_at_the_previous_gears_shift_speed() {
        let setup = SETUP_STOCK;
        let s = stock();
        let chart = build(&setup, &s, None).expect("chart");
        for pair in chart.curves.windows(2) {
            let (prev, next) = (&pair[0], &pair[1]);
            // The road speed is continuous across the shift...
            assert!((next.start_mph - prev.end_mph).abs() < 0.01);
            // ...but the lower ratio turns it at a lower RPM: the vertical drop.
            assert!(next.start_rpm < prev.end_rpm);
            let expected = rpm_at_speed(prev.end_mph, next.ratio, s.tyre_radius);
            assert!((next.start_rpm - expected).abs() < 0.01);
        }
    }

    #[test]
    fn a_tune_shift_point_moves_every_gears_top() {
        let mut setup = SETUP_STOCK;
        let base = build(&setup, &stock(), None).unwrap();
        setup.h.shift_point = Some(5000.0);
        let lower = build(&setup, &stock(), None).unwrap();
        assert!(lower.curves[0].end_mph < base.curves[0].end_mph);
        assert!((lower.curves[0].end_rpm - 5000.0).abs() < 0.01);
        assert!((lower.curves[5].end_rpm - 5000.0).abs() < 0.01);
        // The chained starts follow the new shift speed too.
        assert!((lower.curves[1].start_mph - lower.curves[0].end_mph).abs() < 0.01);
    }

    #[test]
    fn the_speed_axis_stops_at_120_percent_of_top_speed() {
        let setup = SETUP_STOCK;
        let chart = build(&setup, &stock(), Some(100.0)).unwrap();
        assert!((chart.max_mph - 120.0).abs() < 0.01);
    }

    #[test]
    fn a_missing_tyre_radius_or_gears_has_no_chart() {
        let setup = SETUP_STOCK;
        let mut s = stock();
        s.tyre_radius = 0.0;
        assert!(build(&setup, &s, None).is_none());
        let mut s = stock();
        s.gears = 0;
        assert!(build(&setup, &s, None).is_none());
    }

    #[test]
    fn the_final_drive_multiplier_shortens_every_gear() {
        let mut setup = SETUP_STOCK;
        let base = build(&setup, &stock(), None).unwrap();
        setup.h.final_drive = 2.0;
        let shorter = build(&setup, &stock(), None).unwrap();
        assert!((shorter.curves[0].end_mph * 2.0 - base.curves[0].end_mph).abs() < 0.01);
    }

    fn power_stock() -> Stock {
        let mut s = Stock { peak_torque: 426.0, redline: 7600.0, torque_curve_len: 3, ..Stock::default() };
        s.torque_curve[0] = (0.0, 0.0);
        s.torque_curve[1] = (4000.0, 1.0);
        s.torque_curve[2] = (5750.0, 0.5);
        s
    }

    #[test]
    fn the_power_curve_follows_torque_and_reaches_the_redline() {
        let chart = build_power(&power_stock(), 1.0).expect("chart");
        let peak = 426.0 * 4000.0 / HP_PER_NM_RPM;
        assert!((chart.peak_hp - peak).abs() < 1.0);
        assert!((chart.peak_torque - 426.0).abs() < 0.01);
        let last = chart.points.last().unwrap();
        assert!((last.0 - 7600.0).abs() < 0.01);
        assert!((last.1 - 426.0 * 0.5).abs() < 0.01);
        assert!((last.2 - 426.0 * 0.5 * 7600.0 / HP_PER_NM_RPM).abs() < 1.0);
        assert_eq!(chart.max_rpm, 8000.0);
        assert_eq!(chart.max_scale, 500.0);
        let doubled = build_power(&power_stock(), 2.0).unwrap();
        assert!((doubled.peak_hp - 2.0 * chart.peak_hp).abs() < 0.1);
        assert!((doubled.peak_torque - 2.0 * chart.peak_torque).abs() < 0.1);
    }

    #[test]
    #[ignore]
    fn dump_power_items() {
        let Ok(path) = std::env::var("HORIZON_POWER_JSON") else { return; };
        let mut s = Stock {
            gears: 8,
            ratios: [3.98, 2.69, 1.99, 1.61, 1.29, 1.08, 0.95, 0.85],
            redline: 7500.0,
            shift_point: 6800.0,
            final_drive: 3.5,
            tyre_radius: 0.36,
            peak_torque: 705.0,
            torque_curve_len: 0,
            ..Stock::default()
        };
        let curve = [
            (0.0, 0.0),
            (900.0, 0.72),
            (1500.0, 0.87),
            (2000.0, 0.94),
            (2500.0, 1.0),
            (4150.0, 1.0),
            (4500.0, 0.99),
            (5000.0, 0.97),
            (5500.0, 0.94),
            (6800.0, 0.80),
            (7250.0, 0.61),
        ];
        for (i, (rpm, share)) in curve.iter().enumerate() {
            s.torque_curve[i] = (*rpm, *share);
            s.torque_curve_len = (i + 1) as u8;
        }
        let setup = SETUP_STOCK;
        let mut out = Vec::new();
        draw(&mut out, 20.0, 20.0, 440.0, 360.0, &setup, Some(s), Some(86.3 * MPH_PER_MPS), Some(2), "齿比", "不适用");
        draw_power(&mut out, 476.0, 20.0, 440.0, 360.0, Some(s), 1.0, "功率", "不适用");
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let mut json = String::from("[");
        for (i, item) in out.iter().enumerate() {
            if i > 0 {
                json.push(',');
            }
            match item {
                Item::Box { x, y, w, h, slant, top, bottom } => {
                    json.push_str(&format!(
                        "{{\"kind\":\"box\",\"x\":{x},\"y\":{y},\"w\":{w},\"h\":{h},\"slant\":{slant},\"top\":[{},{},{},{}],\"bottom\":[{},{},{},{}]}}",
                        top[0], top[1], top[2], top[3], bottom[0], bottom[1], bottom[2], bottom[3]
                    ));
                }
                Item::Line { x0, y0, x1, y1, width, colour, round } => {
                    json.push_str(&format!(
                        "{{\"kind\":\"line\",\"x0\":{x0},\"y0\":{y0},\"x1\":{x1},\"y1\":{y1},\"width\":{width},\"round\":{round},\"colour\":[{},{},{},{}]}}",
                        colour[0], colour[1], colour[2], colour[3]
                    ));
                }
                Item::Text { x, y, size, face, align, colour, text } => {
                    let face = match face {
                        Face::Text => 0,
                        Face::Title => 1,
                        _ => 0,
                    };
                    let align = match align {
                        Align::Left => 0,
                        Align::Centre => 1,
                        Align::Right => 2,
                    };
                    json.push_str(&format!(
                        "{{\"kind\":\"text\",\"x\":{x},\"y\":{y},\"size\":{size},\"face\":{face},\"align\":{align},\"colour\":[{},{},{},{}],\"text\":\"{}\"}}",
                        colour[0], colour[1], colour[2], colour[3], esc(text)
                    ));
                }
                _ => {}
            }
        }
        json.push(']');
        std::fs::write(path, json).unwrap();
    }

    #[test]
    fn missing_torque_data_has_no_power_chart() {
        let mut s = power_stock();
        s.peak_torque = 0.0;
        assert!(build_power(&s, 1.0).is_none());
        let mut s = power_stock();
        s.torque_curve_len = 1;
        assert!(build_power(&s, 1.0).is_none());
    }
}
