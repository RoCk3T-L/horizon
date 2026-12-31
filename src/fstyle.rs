//! The look the interface uses (the vehicle menu): a racing game's, drawn by
//! `crate::fui`. Colours, builders for its boxes, text and key chips, and line wrapping.

use crate::fui::{Align, Face, Item};

pub const PINK: [f32; 4] = [1.0, 0.16, 0.52, 1.0];
pub const PINK_DEEP: [f32; 4] = [0.80, 0.04, 0.38, 1.0];
pub const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
pub const SOFT: [f32; 4] = [1.0, 1.0, 1.0, 0.86];
pub const DIM: [f32; 4] = [1.0, 1.0, 1.0, 0.52];
pub const INK: [f32; 4] = [0.06, 0.06, 0.09, 1.0];
pub const GREEN: [f32; 4] = [0.22, 0.92, 0.56, 1.0];
pub const PANEL_TOP: [f32; 4] = [0.02, 0.02, 0.04, 0.74];
pub const PANEL_BOTTOM: [f32; 4] = [0.02, 0.02, 0.04, 0.62];
pub const TRACK: [f32; 4] = [1.0, 1.0, 1.0, 0.16];

pub fn with_alpha(c: [f32; 4], a: f32) -> [f32; 4] {
    [c[0], c[1], c[2], c[3] * a.clamp(0.0, 1.0)]
}

/// A box of one colour.
pub fn solid(x: f32, y: f32, w: f32, h: f32, slant: f32, c: [f32; 4]) -> Item {
    Item::Box { x, y, w, h, slant, top: c, bottom: c }
}

/// A line of constant width from (x0, y0) to (x1, y1); `round` rounds its corners (half the width
/// gives round caps).
pub fn line(x0: f32, y0: f32, x1: f32, y1: f32, width: f32, round: f32, c: [f32; 4]) -> Item {
    Item::Line { x0, y0, x1, y1, width, colour: c, round }
}

/// A box whose colour runs from `top` to `bottom`.
pub fn shaded(x: f32, y: f32, w: f32, h: f32, slant: f32, top: [f32; 4], bottom: [f32; 4]) -> Item {
    Item::Box { x, y, w, h, slant, top, bottom }
}



/// The see-through dark panel.
pub fn panel(x: f32, y: f32, w: f32, h: f32, slant: f32) -> Item {
    shaded(x, y, w, h, slant, PANEL_TOP, PANEL_BOTTOM)
}

pub fn text(x: f32, y: f32, size: f32, face: Face, align: Align, colour: [f32; 4], s: impl Into<String>) -> Item {
    Item::Text { x, y, size, face, align, colour, text: s.into() }
}

/// Text with a soft shadow under it.
pub fn shadowed(out: &mut Vec<Item>, x: f32, y: f32, size: f32, face: Face, align: Align, colour: [f32; 4], s: &str) {
    let off = (size / 28.0).max(1.5);
    out.push(text(x + off, y + off, size, face, align, with_alpha(INK, 0.7 * colour[3]), s));
    out.push(text(x, y, size, face, align, colour, s));
}

/// A thin bar: the track, and `share` of it filled.
pub fn meter(out: &mut Vec<Item>, x: f32, y: f32, w: f32, h: f32, share: f32, fill: [f32; 4]) {
    out.push(solid(x, y, w, h, 0.0, TRACK));
    let share = share.clamp(0.0, 1.0);
    if share > 0.0 {
        out.push(solid(x, y, w * share, h, 0.0, fill));
    }
}

/// How wide a key's chip and its text run, with the space after them.
pub fn chip_width(key: &str, does: &str) -> f32 {
    let size = 19.0;
    let w = crate::fui::measure(Face::Title, size, key) + 18.0;
    w + 9.0 + crate::fui::measure(Face::Text, 21.0, does) + 26.0
}

/// A key's chip (a light box with the key's name in dark), then what it does; returns the x after it.
pub fn chip(out: &mut Vec<Item>, x: f32, y: f32, key: &str, does: &str) -> f32 {
    let size = 19.0;
    let w = crate::fui::measure(Face::Title, size, key) + 18.0;
    out.push(solid(x, y, w, 28.0, 4.0, with_alpha(WHITE, 0.92)));
    out.push(text(x + w / 2.0 + 1.0, y + 21.0, size, Face::Title, Align::Centre, INK, key));
    let lx = x + w + 9.0;
    out.push(text(lx, y + 21.0, 21.0, Face::Text, Align::Left, SOFT, does));
    x + chip_width(key, does)
}

/// `text` cut into lines no wider than `width` at `size` units to the em, on spaces, their lengths kept
/// as even as they go.
pub fn wrap(face: Face, size: f32, width: f32, text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in text.split_whitespace() {
        let mut joined = lines.last().cloned().unwrap_or_default();
        if !joined.is_empty() {
            joined.push(' ');
        }
        joined.push_str(word);
        match lines.last_mut() {
            Some(line) if !line.is_empty() && crate::fui::measure(face, size, &joined) <= width => *line = joined,
            _ => lines.push(word.to_owned()),
        }
    }
    // A word moved from the end of a line onto the next one evens the pair out.
    for i in 0..lines.len().saturating_sub(1) {
        while let Some((head, tail)) = lines[i].rsplit_once(' ').map(|(h, t)| (h.to_owned(), t.to_owned())) {
            let wider = crate::fui::measure(face, size, &lines[i]);
            let next = format!("{tail} {}", lines[i + 1]);
            let next_w = crate::fui::measure(face, size, &next);
            if next_w > wider || next_w > width {
                break;
            }
            lines[i] = head;
            lines[i + 1] = next;
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}
