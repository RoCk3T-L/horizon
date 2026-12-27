//! The transmission section's gear chart: engine RPM against road speed for every forward gear.
//!
//! A gear's road speed is `rpm * 2π/60 * tyre_radius / (gear_ratio * final_drive)`, the same relation the
//! gearbox uses: the gearbox's own ratio (the drivetrain's `fGearRatios`, excluding the final drive) times
//! the final drive, with this tune's multipliers on both. Each gear's line ends at its up-shift RPM (the
//! car's own, or this tune's), and the speed axis stops at 120% of the car's top speed. The lines are
//! single slanted boxes, so they stay smooth and cost one item a gear.

use crate::bench_route::handling::Stock;
use crate::fstyle::{panel, solid, text, with_alpha, DIM, PINK, WHITE};
use crate::fui::{Align, Face, Item};
use crate::horizon_tune::Setup;

const IDLE_RPM: f32 = 800.0;
const MPH_PER_MPS: f32 = 2.236_936;
const SPEED_AXIS_SHARE: f32 = 1.2;

const GEAR_COLOURS: [[f32; 4]; 8] = [
    [1.00, 0.16, 0.52, 1.0],
    [0.25, 0.85, 1.00, 1.0],
    [0.35, 0.95, 0.55, 1.0],
    [1.00, 0.82, 0.25, 1.0],
    [1.00, 0.48, 0.20, 1.0],
    [0.70, 0.55, 1.00, 1.0],
    [0.35, 0.95, 0.85, 1.0],
    [1.00, 0.55, 0.80, 1.0],
];

#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    /// 0-based forward gear.
    pub gear: usize,
    /// Effective total ratio (gearbox ratio times final drive and this tune's multipliers).
    pub ratio: f32,
    pub idle_rpm: f32,
    pub top_rpm: f32,
    pub idle_mph: f32,
    pub top_mph: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Chart {
    pub curves: Vec<Curve>,
    pub idle_rpm: f32,
    pub redline: f32,
    /// The plot's full speed range, MPH: 120% of the car's top speed, or a round number at or above
    /// every curve when the top speed is not known.
    pub max_mph: f32,
    /// The plot's full RPM range.
    pub max_rpm: f32,
}

fn speed_mph(rpm: f32, ratio: f32, radius: f32) -> f32 {
    rpm * std::f32::consts::TAU / 60.0 * radius / ratio * MPH_PER_MPS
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
    let mut redline = if stock.shift_top.is_finite() && stock.shift_top > 1000.0 {
        stock.shift_top
    } else {
        0.0
    };
    if redline <= 0.0 {
        for &rpm in &stock.shift_rpm {
            if rpm.is_finite() && rpm > 1000.0 {
                redline = redline.max(rpm);
            }
        }
    }
    if redline < 2000.0 {
        redline = 7000.0;
    }
    let mut curves = Vec::with_capacity(gears);
    let mut max_curve_mph = 0.0f32;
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
        let own_shift = stock.shift_rpm.get(gear).copied().unwrap_or(0.0);
        let set_shift = setup.h.shift_rpm.get(gear).copied().unwrap_or(0.0);
        let top_rpm = if set_shift > 0.0 {
            set_shift
        } else if own_shift > 0.0 {
            own_shift
        } else {
            redline
        };
        let top_rpm = top_rpm.clamp(IDLE_RPM + 100.0, redline.max(IDLE_RPM + 100.0));
        let idle_mph = speed_mph(IDLE_RPM, ratio, radius);
        let top_mph = speed_mph(top_rpm, ratio, radius);
        if !idle_mph.is_finite() || !top_mph.is_finite() {
            continue;
        }
        max_curve_mph = max_curve_mph.max(top_mph);
        curves.push(Curve { gear, ratio, idle_rpm: IDLE_RPM, top_rpm, idle_mph, top_mph });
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
        idle_rpm: IDLE_RPM,
        redline,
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
    // One slanted box per gear: smooth edges, and the top ends at that gear's up-shift RPM.
    for curve in &chart.curves {
        if curve.idle_mph >= chart.max_mph {
            continue;
        }
        let base = GEAR_COLOURS[curve.gear % GEAR_COLOURS.len()];
        let is_highlight = highlight == Some(curve.gear);
        let colour = match highlight {
            Some(_) if is_highlight => WHITE,
            Some(_) => with_alpha(base, 0.38),
            None => with_alpha(base, 0.92),
        };
        let (end_mph, end_rpm) = if curve.top_mph > chart.max_mph {
            let t = (chart.max_mph - curve.idle_mph) / (curve.top_mph - curve.idle_mph);
            (chart.max_mph, curve.idle_rpm + t * (curve.top_rpm - curve.idle_rpm))
        } else {
            (curve.top_mph, curve.top_rpm)
        };
        let thickness = if is_highlight { 4.2 } else { 2.8 };
        let (x0, y0) = (sx(curve.idle_mph), sy(curve.idle_rpm));
        let (x1, y1) = (sx(end_mph).min(px + pw - thickness), sy(end_rpm));
        if x1 <= x0 + 0.5 {
            continue;
        }
        let height = (y0 - y1).max(1.0);
        out.push(solid(x0, y1, thickness, height, x1 - x0, colour));
        let lx = (x1 + thickness + 4.0).min(px + pw - 10.0);
        let ly = (y1 + 4.0).max(py + 12.0);
        out.push(text(
            lx,
            ly,
            14.0,
            Face::Title,
            Align::Left,
            colour,
            format!("{}", curve.gear + 1),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::horizon_tune::STOCK as SETUP_STOCK;

    fn stock() -> Stock {
        Stock {
            gears: 6,
            ratios: [2.98, 1.80, 1.27, 1.00, 0.85, 0.68, 0.0, 0.0],
            shift_rpm: [6000.0, 6100.0, 6200.0, 6300.0, 6400.0, 0.0, 0.0, 0.0],
            final_drive: 3.5,
            tyre_radius: 0.3925,
            shift_top: 6400.0,
            ..Stock::default()
        }
    }

    #[test]
    fn a_gear_line_ends_at_its_shift_rpm() {
        let setup = SETUP_STOCK;
        let chart = build(&setup, &stock(), None).expect("chart");
        assert_eq!(chart.curves.len(), 6);
        let first = &chart.curves[0];
        let expected = 6000.0 * std::f32::consts::TAU / 60.0 * 0.3925 / (2.98 * 3.5) * MPH_PER_MPS;
        assert!((first.top_mph - expected).abs() < 0.01, "{} vs {expected}", first.top_mph);
        assert!((first.top_rpm - 6000.0).abs() < 0.01);
        let top = &chart.curves[5];
        assert!((top.top_rpm - 6400.0).abs() < 0.01);
        assert!(chart.max_mph >= top.top_mph);
        assert_eq!(chart.max_rpm, 7000.0);
    }

    #[test]
    fn a_tune_shift_rpm_moves_that_gears_top() {
        let mut setup = SETUP_STOCK;
        let base = build(&setup, &stock(), None).unwrap();
        setup.h.shift_rpm[0] = 5000.0;
        let lower = build(&setup, &stock(), None).unwrap();
        assert!(lower.curves[0].top_mph < base.curves[0].top_mph);
        assert!((lower.curves[0].top_rpm - 5000.0).abs() < 0.01);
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
        assert!((shorter.curves[0].top_mph * 2.0 - base.curves[0].top_mph).abs() < 0.01);
    }
}
