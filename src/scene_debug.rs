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
    let key = lines.join("\n");
    {
        let mut drawn = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
        if *drawn == key && SHOWN.load(Ordering::Relaxed) {
            return;
        }
        *drawn = key;
    }
    if lines.is_empty() {
        if SHOWN.swap(false, Ordering::Relaxed) {
            crate::fui::hide(Slot::Debug);
        }
        return;
    }
    let mut items = Vec::with_capacity(lines.len() * 2);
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
    crate::fui::show(
        Slot::Debug,
        Layer { anchor: [1.0, 0.0], scale: 1.0, offset: [-MARGIN, MARGIN], items },
    );
    SHOWN.store(true, Ordering::Relaxed);
}
