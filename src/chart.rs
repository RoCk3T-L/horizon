//! The transmission section's gear chart: engine RPM against road speed for every forward gear.
//!
//! A gear's road speed is `rpm * 2π/60 * tyre_radius / (gear_ratio * final_drive)`, the same relation the
//! gearbox uses: the gearbox's own ratio (the drivetrain's `fGearRatios`, excluding the final drive) times
//! the final drive, with this tune's multipliers on both. Only 1st gear draws the full band from idle to the
//! up-shift RPM; every later band starts where the previous one ended, at the post-shift RPM the same road
//! speed gives in that gear's lower ratio (the previous end dropped vertically to the current gear's line).
//! A magenta line at the shift RPM truncates every band; the gear under the cursor is magenta, the rest
//! white, and the speed axis stops at 120% of the car's top speed. The lines are single slanted boxes, so
//! they stay smooth and cost one item a gear.

use crate::bench_route::handling::Stock;
use crate::fstyle::{panel, solid, text, with_alpha, DIM, PINK, WHITE};
use crate::fui::{Align, Face, Item};
use crate::horizon_tune::Setup;

const IDLE_RPM: f32 = 800.0;
const MPH_PER_MPS: f32 = 2.236_936;
const SPEED_AXIS_SHARE: f32 = 1.2;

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
    for i in 0..=4 {
        let t = i as f32 / 4.0;
        let gy = py + ph * t;
        out.push(solid(px, gy, pw, 1.0, 0.0, with_alpha(WHITE, 0.09)));
        out.push(text(
            px - 8.0,
            gy + 5.0,
            14.0,
            Face::Text,
            Align::Right,
            DIM,
            format!("{:.0}", chart.max_rpm * (1.0 - t)),
        ));
        let gx = px + pw * t;
        out.push(solid(gx, py, 1.0, ph, 0.0, with_alpha(WHITE, 0.09)));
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
    out.push(text(px, py - 12.0, 14.0, Face::Title, Align::Left, DIM, "RPM".to_owned()));
    out.push(text(px + pw, y + h - 8.0, 14.0, Face::Title, Align::Right, DIM, "MPH".to_owned()));
    // One slanted box per gear. 1st spans idle to the shift point; every later band starts at the
    // previous band's shift speed (the post-shift RPM), so the bands step down like the game's chart.
    // Unselected bands are white; the highlighted one is the signature magenta.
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
        let (x1, y1) = (sx(end_mph).min(px + pw - thickness), sy(end_rpm));
        if x1 <= x0 + 0.5 {
            continue;
        }
        let height = (y0 - y1).max(1.0);
        out.push(solid(x0, y1, thickness, height, x1 - x0, colour));
    }
    // The up-shift RPM line truncates every band, in the signature magenta.
    out.push(solid(px, sy(chart.shift_rpm), pw, 2.5, 0.0, PINK));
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
}
