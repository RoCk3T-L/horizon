//! Top-right readout of the scene detection results: each check that fires publishes a readable
//! line here, so the detections can be compared against what the game actually shows. Drawn on its
//! own slot above everything else, independent of the speedometer.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use crate::fui::{Align, Face, Item, Layer, Slot};

const SIZE: f32 = 21.0;
const LINE_H: f32 = 29.0;
const MARGIN: f32 = 22.0;
const MAX_LINES: usize = 16;

static SCENE: Mutex<Vec<String>> = Mutex::new(Vec::new());
static SHOWN: AtomicBool = AtomicBool::new(false);
static DRAWN: Mutex<String> = Mutex::new(String::new());
static LOGGED: Mutex<String> = Mutex::new(String::new());
static LOG_AT: AtomicI64 = AtomicI64::new(i64::MIN);

/// Publishes the scene checks that are active now (script thread).
pub fn publish_scene(labels: Vec<String>) {
    *SCENE.lock().unwrap_or_else(|e| e.into_inner()) = labels;
    log_now(crate::bench_route::since_epoch_ms());
}

fn combined() -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for label in SCENE.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if !lines.contains(label) {
            lines.push(label.clone());
        }
    }
    lines
}

fn log_now(now: i64) {
    let joined = combined().join(" | ");
    let mut logged = LOGGED.lock().unwrap_or_else(|e| e.into_inner());
    if *logged != joined && now.saturating_sub(LOG_AT.load(Ordering::Relaxed)) >= 1000 {
        *logged = joined.clone();
        LOG_AT.store(now, Ordering::Relaxed);
        tracing::info!(scenes = %joined, "horizon: scenes");
    }
}

/// One look, once a presented frame: lays the active labels out from the top-right corner.
pub fn frame() {
    let mut lines = combined();
    lines.truncate(MAX_LINES);
    let (dots_visible, dot_bits) = crate::bench_route::abs_probe::dots();
    let key = format!("{}\n{dots_visible}\n{dot_bits:x}", lines.join("\n"));
    {
        let mut drawn = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
        if *drawn == key && SHOWN.load(Ordering::Relaxed) {
            return;
        }
        *drawn = key;
    }
    if lines.is_empty() && !dots_visible {
        if SHOWN.swap(false, Ordering::Relaxed) {
            crate::fui::hide(Slot::Debug);
        }
        return;
    }
    let mut items = Vec::with_capacity(lines.len() * 2 + 12);
    let mut y = 0.0f32;
    for line in &lines {
        let w = crate::fui::measure(Face::Text, SIZE, line);
        items.push(Item::Box {
            x: -(w + 16.0),
            y,
            w: w + 16.0,
            h: LINE_H - 2.0,
            slant: 0.0,
            top: [0.0, 0.0, 0.0, 0.55],
            bottom: [0.0, 0.0, 0.0, 0.55],
        });
        items.push(Item::Text {
            x: -8.0,
            y: y + SIZE,
            size: SIZE,
            face: Face::Text,
            align: Align::Right,
            colour: [1.0, 0.94, 0.45, 1.0],
            text: line.clone(),
        });
        y += LINE_H;
    }
    if dots_visible {
        let y_row = y + 8.0;
        let cell_w = 46.0f32;
        let labels = crate::bench_route::abs_probe::DOT_LABELS;
        let total_w = cell_w * labels.len() as f32;
        for (i, label) in labels.iter().enumerate() {
            let center_x = -total_w + i as f32 * cell_w + cell_w / 2.0;
            let lit = dot_bits & (1 << i) != 0;
            let colour = if lit { [1.0, 0.55, 0.1, 1.0] } else { [0.35, 0.35, 0.35, 0.55] };
            items.push(Item::Ring {
                x: center_x - 6.5,
                y: y_row,
                size: 13.0,
                inner: 0.0,
                outer: 1.0,
                glow: if lit { 0.45 } else { 0.0 },
                strength: 1.0,
                colour,
                glow_colour: [1.0, 0.55, 0.1, 1.0],
            });
            items.push(Item::Text {
                x: center_x,
                y: y_row + 22.0,
                size: 10.0,
                face: Face::Text,
                align: Align::Centre,
                colour: if lit { [1.0, 0.94, 0.45, 1.0] } else { [0.65, 0.65, 0.65, 0.85] },
                text: (*label).to_owned(),
            });
        }
    }
    crate::fui::show(
        Slot::Debug,
        Layer { anchor: [1.0, 0.0], scale: 1.0, offset: [-MARGIN, MARGIN], items },
    );
    SHOWN.store(true, Ordering::Relaxed);
}
